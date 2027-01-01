//! Lua configuration overrides and plugin host (commands and status widgets).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mlua::{Function, Lua, RegistryKey, Table, Value};

use crate::config::{Config, ConfigError};
use crate::status::StatusContext;

/// A Lua script or plugin failed to load or execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LuaError {
    message: String,
}

impl LuaError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for LuaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LuaError {}

type ScriptRegistry = Arc<Mutex<HashMap<String, Arc<RegistryKey>>>>;

fn resolve_script(base: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

fn default_init_path(base: &Path) -> PathBuf {
    base.join("init.lua")
}

fn default_plugins_dir(base: &Path) -> PathBuf {
    base.join("plugins")
}

fn read_script(path: &Path) -> Result<String, LuaError> {
    std::fs::read_to_string(path)
        .map_err(|error| LuaError::new(format!("cannot read '{}': {error}", path.display())))
}

fn run_script(lua: &Lua, path: &Path, source: &str) -> Result<(), LuaError> {
    if let Some(parent) = path.parent()
        && let Ok(package) = lua.globals().get::<Table>("package")
    {
        let current = package
            .get::<String>("path")
            .unwrap_or_else(|_| ".".to_string());
        let mut parent_text = parent.to_string_lossy().replace('\\', "/");
        if !parent_text.ends_with('/') {
            parent_text.push('/');
        }
        let extra = format!("{parent_text}?.lua;{parent_text}?/init.lua;");
        let _ = package.set("path", format!("{extra}{current}"));
    }
    lua.load(source)
        .set_name(path.to_string_lossy().to_string())
        .exec()
        .map_err(|error| LuaError::new(format!("lua '{}': {error}", path.display())))
}

fn lua_to_toml(value: &Value) -> Result<toml::Value, String> {
    Ok(match value {
        Value::Nil => return Err("nil is not a valid setting value".to_string()),
        Value::Boolean(value) => toml::Value::Boolean(*value),
        Value::Integer(value) => toml::Value::Integer(*value),
        Value::Number(value) => toml::Value::Float(*value),
        Value::String(value) => toml::Value::String(value.to_string_lossy()),
        Value::Table(table) => {
            let mut entries: Vec<(Option<i64>, String, Value)> = Vec::new();
            for pair in table.clone().pairs::<Value, Value>() {
                let (key, value) = pair.map_err(|error| error.to_string())?;
                match key {
                    Value::Integer(index) if index > 0 => {
                        entries.push((Some(index), String::new(), value));
                    }
                    Value::String(text) => {
                        entries.push((None, text.to_string_lossy(), value));
                    }
                    _ => return Err("table keys must be strings or positive integers".to_string()),
                }
            }
            let all_array =
                !entries.is_empty() && entries.iter().all(|(index, _, _)| index.is_some());
            if all_array {
                let mut indexed: BTreeMap<i64, Value> = BTreeMap::new();
                for (index, _, value) in entries {
                    indexed.insert(index.expect("checked"), value);
                }
                let contiguous = indexed
                    .keys()
                    .enumerate()
                    .all(|(position, key)| *key == position as i64 + 1);
                if contiguous {
                    let mut array = Vec::with_capacity(indexed.len());
                    for (_, value) in indexed {
                        array.push(lua_to_toml(&value)?);
                    }
                    toml::Value::Array(array)
                } else {
                    let mut out = toml::Table::new();
                    for (index, value) in indexed {
                        out.insert(index.to_string(), lua_to_toml(&value)?);
                    }
                    toml::Value::Table(out)
                }
            } else {
                let mut out = toml::Table::new();
                for (_, key, value) in entries {
                    out.insert(key, lua_to_toml(&value)?);
                }
                toml::Value::Table(out)
            }
        }
        other => return Err(format!("unsupported Lua value type: {}", other.type_name())),
    })
}

fn normalize_number(path: &str, value: toml::Value) -> toml::Value {
    match path {
        "font.size" | "background.opacity" | "colors.unfocused_dim" => match value {
            toml::Value::Integer(number) => toml::Value::Float(number as f64),
            other => other,
        },
        "upload.max_mb" => match value {
            toml::Value::Float(number) if number.fract() == 0.0 => {
                toml::Value::Integer(number as i64)
            }
            other => other,
        },
        _ => value,
    }
}

fn set_path(root: &mut toml::Table, path: &str, value: toml::Value) -> Result<(), String> {
    let value = normalize_number(path, value);
    let parts: Vec<&str> = path.split('.').filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        return Err("setting path must not be empty".to_string());
    }
    let mut current = root;
    for part in &parts[..parts.len() - 1] {
        let entry = current
            .entry((*part).to_string())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        match entry {
            toml::Value::Table(table) => current = table,
            _ => return Err(format!("'{part}' is not a table in '{path}'")),
        }
    }
    current.insert(parts[parts.len() - 1].to_string(), value);
    Ok(())
}

fn install_config_api(lua: &Lua, root: Arc<Mutex<toml::Table>>) -> mlua::Result<()> {
    let termina = lua.create_table()?;
    let set_root = root.clone();
    let set_fn = lua.create_function(move |_, (path, value): (String, Value)| {
        let converted = lua_to_toml(&value).map_err(mlua::Error::runtime)?;
        let mut table = set_root
            .lock()
            .map_err(|_| mlua::Error::runtime("config table lock poisoned"))?;
        set_path(&mut table, &path, converted).map_err(mlua::Error::runtime)?;
        Ok(true)
    })?;
    termina.set("set", set_fn)?;
    install_stub_registrations(lua, &termina)?;
    lua.globals().set("termia", &termina)?;
    lua.globals().set("termina", &termina)?;
    Ok(())
}

fn install_stub_registrations(lua: &Lua, termina: &Table) -> mlua::Result<()> {
    let command = lua.create_function(|_, (_name, _func): (String, Function)| Ok(()))?;
    let widget = lua.create_function(|_, (_name, _func): (String, Function)| Ok(()))?;
    let log = lua.create_function(|_, message: String| {
        eprintln!("[lua] {message}");
        Ok(())
    })?;
    termina.set("command", command)?;
    termina.set("widget", widget)?;
    termina.set("log", log)?;
    Ok(())
}

fn install_plugin_api(
    lua: &Lua,
    commands: ScriptRegistry,
    widgets: ScriptRegistry,
) -> mlua::Result<()> {
    let termina = lua.create_table()?;
    let command_fn = {
        let commands = commands.clone();
        lua.create_function(move |lua, (name, func): (String, Function)| {
            if name.is_empty() {
                return Err(mlua::Error::runtime("command name must not be empty"));
            }
            let key = Arc::new(lua.create_registry_value(func)?);
            let mut map = commands
                .lock()
                .map_err(|_| mlua::Error::runtime("command registry lock poisoned"))?;
            map.insert(name, key);
            Ok(())
        })?
    };
    let widget_fn = {
        let widgets = widgets.clone();
        lua.create_function(move |lua, (name, func): (String, Function)| {
            if name.is_empty() {
                return Err(mlua::Error::runtime("widget name must not be empty"));
            }
            let key = Arc::new(lua.create_registry_value(func)?);
            let mut map = widgets
                .lock()
                .map_err(|_| mlua::Error::runtime("widget registry lock poisoned"))?;
            map.insert(name, key);
            Ok(())
        })?
    };
    let noop_set = lua.create_function(|_, (_path, _value): (String, Value)| Ok(false))?;
    let log = lua.create_function(|_, message: String| {
        eprintln!("[lua] {message}");
        Ok(())
    })?;
    termina.set("command", command_fn)?;
    termina.set("widget", widget_fn)?;
    termina.set("set", noop_set)?;
    termina.set("log", log)?;
    lua.globals().set("termia", &termina)?;
    lua.globals().set("termina", &termina)?;
    Ok(())
}

fn script_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("lua"))
        })
        .collect();
    files.sort();
    files
}

fn init_script_plan(config: &Config) -> Result<Option<PathBuf>, LuaError> {
    let Some(base) = config.source_dir.as_deref() else {
        return Ok(None);
    };
    if let Some(init) = &config.lua.init {
        let path = resolve_script(base, init);
        if !path.is_file() {
            return Err(LuaError::new(format!(
                "lua init script '{}' not found",
                path.display()
            )));
        }
        return Ok(Some(path));
    }
    let path = default_init_path(base);
    Ok(path.is_file().then_some(path))
}

fn plugin_script_plan(config: &Config) -> Result<Vec<PathBuf>, LuaError> {
    let Some(base) = config.source_dir.as_deref() else {
        return Ok(Vec::new());
    };
    let dir = match &config.lua.plugins_dir {
        Some(dir) => resolve_script(base, dir),
        None => default_plugins_dir(base),
    };
    if !dir.exists() {
        if config.lua.plugins_dir.is_some() {
            return Err(LuaError::new(format!(
                "lua plugins directory '{}' not found",
                dir.display()
            )));
        }
        return Ok(Vec::new());
    }
    if !dir.is_dir() {
        return Err(LuaError::new(format!(
            "lua plugins path '{}' is not a directory",
            dir.display()
        )));
    }
    Ok(script_files(&dir))
}

/// Apply `init.lua` (when present/configured) to a loaded configuration.
pub(crate) fn apply_config_script(config: &Config) -> Result<Config, ConfigError> {
    let Some(path) =
        init_script_plan(config).map_err(|error| ConfigError::new(error.to_string()))?
    else {
        return Ok(config.clone());
    };
    let source = read_script(&path).map_err(|error| ConfigError::new(error.to_string()))?;
    let root = Arc::new(Mutex::new(config.to_table()));
    let lua = Lua::new();
    install_config_api(&lua, root.clone())
        .map_err(|error| ConfigError::new(format!("lua API error: {error}")))?;
    run_script(&lua, &path, &source).map_err(|error| ConfigError::new(error.to_string()))?;
    let table = root
        .lock()
        .map_err(|_| ConfigError::new("lua config table lock poisoned"))?
        .clone();
    let mut patched = Config::from_table(table)
        .map_err(|error| ConfigError::new(format!("lua '{}': {}", path.display(), error)))?;
    patched.source_dir = config.source_dir.clone();
    Ok(patched)
}

/// One loaded Lua runtime with registered plugin commands and status widgets.
pub struct LuaHost {
    lua: Lua,
    commands: ScriptRegistry,
    widgets: ScriptRegistry,
}

impl LuaHost {
    pub fn load(config: &Config) -> Result<Self, LuaError> {
        let commands: ScriptRegistry = Arc::new(Mutex::new(HashMap::new()));
        let widgets: ScriptRegistry = Arc::new(Mutex::new(HashMap::new()));
        let lua = Lua::new();
        install_plugin_api(&lua, commands.clone(), widgets.clone())
            .map_err(|error| LuaError::new(format!("lua API error: {error}")))?;
        if config.lua.enabled {
            let mut scripts = Vec::new();
            if let Some(path) = init_script_plan(config)? {
                scripts.push(path);
            }
            scripts.extend(plugin_script_plan(config)?);
            for path in scripts {
                let source = read_script(&path)?;
                run_script(&lua, &path, &source)?;
            }
        }
        Ok(Self {
            lua,
            commands,
            widgets,
        })
    }

    pub fn has_command(&self, name: &str) -> bool {
        self.commands
            .lock()
            .map(|map| map.contains_key(name))
            .unwrap_or(false)
    }

    pub fn has_widget(&self, name: &str) -> bool {
        self.widgets
            .lock()
            .map(|map| map.contains_key(name))
            .unwrap_or(false)
    }

    pub fn call_command(
        &self,
        name: &str,
        args: &[String],
        ctx: &StatusContext,
    ) -> Result<Option<String>, LuaError> {
        let key = {
            let map = self
                .commands
                .lock()
                .map_err(|_| LuaError::new("lua command registry lock poisoned"))?;
            map.get(name).cloned()
        };
        let Some(key) = key else {
            return Err(LuaError::new(format!("unknown lua command '{name}'")));
        };
        let func = self
            .lua
            .registry_value::<Function>(&key)
            .map_err(|error| LuaError::new(error.to_string()))?;
        let args_table = self
            .lua
            .create_table()
            .map_err(|error| LuaError::new(error.to_string()))?;
        for (index, arg) in args.iter().enumerate() {
            args_table
                .set(index + 1, arg.as_str())
                .map_err(|error| LuaError::new(error.to_string()))?;
        }
        let ctx_table = self.context_table(ctx)?;
        let value = func
            .call::<Value>((args_table, ctx_table))
            .map_err(|error| LuaError::new(format!("lua command '{name}': {error}")))?;
        Ok(lua_return_string(&value))
    }

    pub fn call_widget(&self, name: &str, ctx: &StatusContext) -> Result<String, LuaError> {
        let key = {
            let map = self
                .widgets
                .lock()
                .map_err(|_| LuaError::new("lua widget registry lock poisoned"))?;
            map.get(name).cloned()
        };
        let Some(key) = key else {
            return Err(LuaError::new(format!("unknown lua widget '{name}'")));
        };
        let func = self
            .lua
            .registry_value::<Function>(&key)
            .map_err(|error| LuaError::new(error.to_string()))?;
        let ctx_table = self.context_table(ctx)?;
        let value = func
            .call::<Value>(ctx_table)
            .map_err(|error| LuaError::new(format!("lua widget '{name}': {error}")))?;
        Ok(lua_return_string(&value).unwrap_or_default())
    }

    fn context_table(&self, ctx: &StatusContext) -> Result<Table, LuaError> {
        let table = self
            .lua
            .create_table()
            .map_err(|error| LuaError::new(error.to_string()))?;
        let pair = |key: &str, value: &str| {
            table
                .set(key, value)
                .map_err(|error| LuaError::new(error.to_string()))
        };
        pair("session", &ctx.session)?;
        pair("tab_index", &ctx.tab_index.to_string())?;
        pair("tab_title", &ctx.tab_title)?;
        pair("tab", &ctx.tab_label())?;
        pair("cwd", &ctx.cwd_str())?;
        pair("user", &ctx.user)?;
        pair("host", &ctx.host)?;
        Ok(table)
    }
}

fn lua_return_string(value: &Value) -> Option<String> {
    match value {
        Value::Nil => None,
        Value::String(text) => Some(text.to_string_lossy()),
        Value::Integer(number) => Some(number.to_string()),
        Value::Number(number) => Some(number.to_string()),
        Value::Boolean(value) => Some(value.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::status::{StatusContext, StatusEngine};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "termina-lua-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn loads_plugin_commands_and_widgets() {
        let dir = temp_dir("plugins");
        std::fs::write(
            dir.join("config.toml"),
            "[status]\nright = \"#{widget:hello}|#{git_branch}\"\n",
        )
        .expect("config");
        std::fs::create_dir_all(dir.join("plugins")).expect("plugins dir");
        std::fs::write(
            dir.join("plugins/hello.lua"),
            r#"
            termina.command("greet", function(args, ctx)
                return "hi " .. tostring(args[1] or "") .. " from " .. ctx.session
            end)
            termina.widget("hello", function(ctx)
                return ctx.tab_title .. ":" .. ctx.user
            end)
        "#,
        )
        .expect("plugin");
        let config = Config::load_from(&dir.join("config.toml")).expect("config load");
        let engine = StatusEngine::from_config(&config).expect("status engine");
        let ctx = StatusContext {
            session: "work".to_string(),
            tab_index: 2,
            tab_title: "build".to_string(),
            cwd: None,
            user: "alice".to_string(),
            host: "box".to_string(),
        };
        let line = engine.render(&ctx);
        assert_eq!(line.right, "build:alice|-");
        assert!(engine.lua_has_command("greet"));
        assert_eq!(
            engine
                .lua_command("greet", &["bob".to_string()], &ctx)
                .unwrap()
                .as_deref(),
            Some("hi bob from work")
        );
        assert!(engine.lua_command("missing", &[], &ctx).is_err());

        let mut manager = crate::session::SessionManager::from_config(&config).expect("manager");
        manager.new_session("work", 80, 24).expect("new session");
        let reply = manager
            .dispatch_command("work", "greet bob")
            .expect("plugin command dispatch");
        assert_eq!(reply.message, "hi bob from work");
        manager.close_session("work").expect("close");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugin_load_failure_reports_script_path() {
        let dir = temp_dir("bad");
        std::fs::write(dir.join("config.toml"), "").expect("config");
        std::fs::create_dir_all(dir.join("plugins")).expect("plugins dir");
        std::fs::write(dir.join("plugins/broken.lua"), "this is not lua").expect("bad plugin");
        let config = Config::load_from(&dir.join("config.toml")).expect("config load");
        let error = StatusEngine::from_config(&config)
            .err()
            .expect("plugin error");
        assert!(error.contains("broken.lua"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
