//! `waycorectl`: command-line client for the Waycore IPC socket.
//!
//! Finds the socket through `$WAYCORE_SOCKET` (set for every app Waycore
//! starts), or else from `$WAYLAND_DISPLAY`.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::ExitCode,
};

use waycore_ipc::{Command, Query, Reply, Request, WindowInfo, encode};
use waycore_plugin_api::{WindowId, WindowStateChange};

const USAGE: &str = "\
usage: waycorectl [--json] <command>

queries:
  windows                 list windows
  outputs                 list outputs
  focused                 show the focused window
  plugins                 list loaded plugins
  version                 show Waycore's version

commands:
  spawn <program> [args]  start a program
  focus <id>              focus and raise a window
  close <id>              ask a window to close
  kill <id>               disconnect a window's app
  maximize <id>           toggle maximized
  reload                  reload the config file
  quit                    stop Waycore

  screenshot <file.png>   save what Waycore shows (debugging)
  subscribe [event...]    print events as they happen (all if none given),
                          e.g. window_opened window_closed focus_changed
  send <json>             send a raw request line

--json prints the raw JSON replies.";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("waycorectl: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let json = args.first().is_some_and(|a| a == "--json");
    if json {
        args.remove(0);
    }
    let Some((verb, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return Ok(ExitCode::FAILURE);
    };

    let id = || -> Result<WindowId, String> {
        rest.first()
            .and_then(|s| s.parse().ok())
            .map(WindowId)
            .ok_or_else(|| format!("{verb} needs a window id (see `waycorectl windows`)"))
    };
    let request = match verb.as_str() {
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        "windows" => Request::Query(Query::Windows),
        "outputs" => Request::Query(Query::Outputs),
        "focused" => Request::Query(Query::Focused),
        "plugins" => Request::Query(Query::Plugins),
        "version" => Request::Query(Query::Version),
        "spawn" if !rest.is_empty() => Request::Command(Command::Spawn {
            cmd: rest.to_vec(),
            env: vec![],
        }),
        "spawn" => return Err("spawn needs a program".into()),
        "focus" => Request::Command(Command::Focus(id()?)),
        "close" => Request::Command(Command::Close(id()?)),
        "kill" => Request::Command(Command::Kill(id()?)),
        "maximize" => Request::Command(Command::SetState(id()?, WindowStateChange::ToggleMaximize)),
        "reload" => Request::Command(Command::ReloadConfig),
        "quit" => Request::Command(Command::Quit),
        "subscribe" => Request::Subscribe(rest.to_vec()),
        "screenshot" => {
            let path = rest.first().ok_or("screenshot needs a file name")?;
            // The compositor writes the file, so give it an absolute path.
            let path = std::path::absolute(path).map_err(|e| format!("bad path: {e}"))?;
            Request::Screenshot(path)
        }
        "send" => {
            let raw = rest.join(" ");
            serde_json::from_str(&raw).map_err(|e| format!("not a valid request: {e}"))?
        }
        other => return Err(format!("unknown command {other:?} (try --help)")),
    };

    let path = socket_path()?;
    let mut stream =
        UnixStream::connect(&path).map_err(|e| format!("can't connect to {}: {e}", path.display()))?;
    stream
        .write_all(&encode(&request))
        .map_err(|e| format!("send failed: {e}"))?;

    let subscribe = matches!(request, Request::Subscribe(_));
    if !subscribe {
        // A reply should come at once (a screenshot takes one frame). Don't
        // hang forever if Waycore is stuck.
        let timeout = Some(std::time::Duration::from_secs(10));
        stream.set_read_timeout(timeout).map_err(|e| e.to_string())?;
    }
    let mut lines = BufReader::new(stream).lines();
    let mut failed = false;
    loop {
        let Some(line) = lines.next() else {
            if subscribe {
                eprintln!("waycorectl: Waycore closed the connection");
            }
            break;
        };
        let line = line.map_err(|e| format!("read failed: {e}"))?;
        let reply: Reply = serde_json::from_str(&line).map_err(|e| format!("bad reply {line:?}: {e}"))?;
        failed |= matches!(reply, Reply::Error(_));
        if json {
            println!("{line}");
        } else {
            print_reply(reply);
        }
        if !subscribe {
            break;
        }
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn socket_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os(waycore_ipc::SOCKET_ENV).filter(|p| !p.is_empty()) {
        return Ok(path.into());
    }
    let display = std::env::var("WAYLAND_DISPLAY")
        .map_err(|_| "neither WAYCORE_SOCKET nor WAYLAND_DISPLAY is set; is Waycore running?")?;
    waycore_ipc::socket_path(&display).ok_or_else(|| "XDG_RUNTIME_DIR is not set".into())
}

fn print_window(w: &WindowInfo) {
    let mut flags = Vec::new();
    if w.focused {
        flags.push("focused");
    }
    if w.maximized {
        flags.push("maximized");
    }
    println!(
        "{:>4}  {:<28} {:<40} {}x{} at {},{}  {}",
        w.id.0,
        truncate(&w.app_id, 28),
        truncate(&w.title, 40),
        w.frame.w,
        w.frame.h,
        w.frame.x,
        w.frame.y,
        flags.join(",")
    );
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n - 1).chain(['…']).collect()
    }
}

fn print_reply(reply: Reply) {
    match reply {
        Reply::Ok => {}
        Reply::Error(e) => eprintln!("error: {e}"),
        Reply::Windows(ws) if ws.is_empty() => println!("no windows"),
        Reply::Windows(ws) => {
            println!("{:>4}  {:<28} {:<40} geometry", "id", "app_id", "title");
            ws.iter().for_each(print_window);
        }
        Reply::Outputs(os) => {
            for o in os {
                let (r, w) = (o.rect, o.work_area);
                print!("{}  {}x{} at {},{}", o.name, r.w, r.h, r.x, r.y);
                if w != r {
                    // Panels reserve part of the screen.
                    print!("  (work area {}x{} at {},{})", w.w, w.h, w.x, w.y);
                }
                println!();
            }
        }
        Reply::Focused(Some(w)) => print_window(&w),
        Reply::Focused(None) => println!("no window is focused"),
        Reply::Plugins(ps) => ps.iter().for_each(|p| println!("{p}")),
        Reply::Version(v) => println!("Waycore {v}"),
        Reply::Event(e) => println!("{}", serde_json::to_string(&e).unwrap_or_default()),
    }
}
