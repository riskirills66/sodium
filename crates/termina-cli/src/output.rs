//! Plain stdout formatting for headless control results (R48, R51, R53, R60, R70).

use termina_proto::ControlValue;

use crate::CliError;

/// Format one control result as plain text/TSV, with no decoration or JSON.
pub fn format_control_value(value: &ControlValue) -> Result<String, CliError> {
    Ok(match value {
        ControlValue::None => String::new(),
        ControlValue::Pane(pane) => format!("{pane}\n"),
        ControlValue::TabPane { tab, pane } => format!("{tab}\t{pane}\n"),
        ControlValue::Sessions(sessions) => {
            let mut sorted = sessions.clone();
            sorted.sort_by(|left, right| left.name.cmp(&right.name));
            let mut out = String::new();
            for session in sorted {
                out.push_str(&format!(
                    "{}\t{}\t{}\n",
                    session.name,
                    session.panes,
                    u8::from(session.attached)
                ));
            }
            out
        }
        ControlValue::Tabs(tabs) => {
            let mut sorted = tabs.clone();
            sorted.sort_by_key(|tab| tab.index);
            let mut out = String::new();
            for tab in sorted {
                let state = if tab.active { "active" } else { "inactive" };
                out.push_str(&format!("{}\t{}\t{}\n", tab.index, state, tab.panes));
            }
            out
        }
        ControlValue::Panes(panes) => {
            let mut sorted = panes.clone();
            sorted.sort_by_key(|pane| pane.id);
            let mut out = String::new();
            for pane in sorted {
                let state = if pane.focused { "focused" } else { "unfocused" };
                out.push_str(&format!(
                    "{}\t{}\t{}\t{}\n",
                    pane.id, pane.tab_index, state, pane.pid
                ));
            }
            out
        }
        ControlValue::Text(text) => text.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use termina_proto::{PaneInfo, SessionInfo, TabInfo};

    #[test]
    fn formats_tsv_lists_sorted_and_empty_lists_print_nothing() {
        let sessions = ControlValue::Sessions(vec![
            SessionInfo {
                name: "zeta".to_string(),
                panes: 2,
                attached: true,
            },
            SessionInfo {
                name: "alpha".to_string(),
                panes: 1,
                attached: false,
            },
        ]);
        assert_eq!(
            format_control_value(&sessions).unwrap(),
            "alpha\t1\t0\nzeta\t2\t1\n"
        );
        assert_eq!(
            format_control_value(&ControlValue::Sessions(Vec::new())).unwrap(),
            ""
        );
        assert_eq!(format_control_value(&ControlValue::None).unwrap(), "");
        assert_eq!(format_control_value(&ControlValue::Pane(7)).unwrap(), "7\n");
        assert_eq!(
            format_control_value(&ControlValue::TabPane { tab: 2, pane: 5 }).unwrap(),
            "2\t5\n"
        );
    }

    #[test]
    fn formats_tabs_panes_and_raw_capture() {
        let tabs = ControlValue::Tabs(vec![
            TabInfo {
                index: 2,
                active: false,
                panes: 3,
            },
            TabInfo {
                index: 1,
                active: true,
                panes: 1,
            },
        ]);
        assert_eq!(
            format_control_value(&tabs).unwrap(),
            "1\tactive\t1\n2\tinactive\t3\n"
        );
        let panes = ControlValue::Panes(vec![
            PaneInfo {
                id: 9,
                tab_index: 1,
                focused: false,
                pid: 42,
            },
            PaneInfo {
                id: 3,
                tab_index: 1,
                focused: true,
                pid: 41,
            },
        ]);
        assert_eq!(
            format_control_value(&panes).unwrap(),
            "3\t1\tfocused\t41\n9\t1\tunfocused\t42\n"
        );
        assert_eq!(
            format_control_value(&ControlValue::Text("line1\nline2\n".to_string())).unwrap(),
            "line1\nline2\n"
        );
        assert_eq!(
            format_control_value(&ControlValue::Text(String::new())).unwrap(),
            ""
        );
    }
}
