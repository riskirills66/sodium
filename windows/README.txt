sodium for Windows (portable)
=============================

Keep sodium.exe, sodium-gui.exe, sodiumd.exe, conpty.dll and OpenConsole.exe in the same
folder. conpty.dll + OpenConsole.exe are the bundled Windows Terminal ConPTY pair; sodium
stages them beside its session host so pane apps' Kitty graphics reach the window.

  sodium-gui.exe   Native window, no console
  sodium.exe       Terminal UI or headless CLI (run `sodium --help`)
  sodiumd.exe      Daemon frontend/session host (normally auto-started; live sessions
                   survive frontend/client restarts while the session host runs)

 Your config file is optional: %APPDATA%\sodium\config.toml

 License: MIT (see LICENSE). Third-party notices are in THIRD_PARTY_NOTICES.txt.

 This portable folder does not add PATH, Start Menu or uninstall entries.
 Use the setup EXE from the release for a normal per-user install with an
 uninstaller in Settings > Apps. Running an installed update keeps live
 sessions alive in the session host; closing all sessions ends them.
