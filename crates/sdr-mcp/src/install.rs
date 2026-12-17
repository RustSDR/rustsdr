//! Adding RustSDR to assistants: config entries, deep links and the Claude Desktop config merge.
//! Every client starts the bundled `rustsdr mcp --connect <url>`, which reads the token from the
//! user's secrets file, so no token is written into another program's config.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const NAME: &str = "rustsdr";

/// The app's endpoint on this computer.
pub fn local_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/mcp")
}

/// The stdio server entry: `command` + `args`.
pub fn server(exe: &Path, url: &str) -> Value {
    json!({ "command": exe.display().to_string(), "args": ["mcp", "--connect", url] })
}

/// `{"mcpServers": {"rustsdr": …}}`, the format most clients read.
pub fn config_json(exe: &Path, url: &str) -> String {
    serde_json::to_string_pretty(&json!({ "mcpServers": { NAME: server(exe, url) } }))
        .unwrap_or_default()
}

/// The `rustsdr` command-line program installed next to the app (or, in a development build,
/// next to `target/<profile>/sdr-app`).
pub fn bundled_rustsdr() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let name = if cfg!(windows) {
        "rustsdr.exe"
    } else {
        "rustsdr"
    };
    let dir = exe.parent().ok_or("no folder")?;
    // `deps/` holds test binaries during development; the program is one level up.
    [dir.to_path_buf(), dir.join("..")].iter().map(|d| d.join(name)).find(|p| p.is_file()).map(|p| p.canonicalize().unwrap_or(p)).ok_or(format!(
        "The rustsdr program was not found next to RustSDR (in {}). Development build? Run `cargo build -p sdr-server` first.",
        dir.display()
    ))
}

/// Claude Desktop's config file on this system.
pub fn claude_desktop_config() -> Option<PathBuf> {
    let home = std::env::home_dir()?;
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Claude")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?).join("Claude")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or(home.join(".config"))
            .join("Claude")
    };
    Some(dir.join("claude_desktop_config.json"))
}

/// Sets `mcpServers.rustsdr` in a Claude Desktop config file, keeping everything else. An existing
/// file is copied to `<name>.rustsdr-backup-<unix time>` first; returns that copy's path. A file
/// that is not valid JSON is left alone.
pub fn add_to_claude_desktop(config: &Path, entry: Value) -> Result<Option<PathBuf>, String> {
    let old = match std::fs::read_to_string(config) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", config.display())),
    };
    let mut root: Value = match old.as_deref().map(str::trim) {
        None | Some("") => json!({}),
        Some(t) => serde_json::from_str(t).map_err(|e| {
            format!(
                "{} is not valid JSON ({e}); fix or remove it, then try again",
                config.display()
            )
        })?,
    };
    let servers = root
        .as_object_mut()
        .ok_or("the config is not a JSON object")?
        .entry("mcpServers")
        .or_insert(json!({}));
    servers
        .as_object_mut()
        .ok_or("mcpServers in the config is not an object")?
        .insert(NAME.into(), entry);
    let backup = match &old {
        Some(text) => {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let b = config.with_file_name(format!(
                "{}.rustsdr-backup-{secs}",
                config
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("config.json")
            ));
            std::fs::write(&b, text).map_err(|e| format!("backup {}: {e}", b.display()))?;
            Some(b)
        }
        None => None,
    };
    if let Some(dir) = config.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    // Write beside it and rename, so Claude never reads a half-written file.
    let tmp = config.with_extension("json.rustsdr-tmp");
    std::fs::write(
        &tmp,
        serde_json::to_string_pretty(&root).unwrap_or_default(),
    )
    .and_then(|_| std::fs::rename(&tmp, config))
    .map_err(|e| format!("{}: {e}", config.display()))?;
    Ok(backup)
}

/// Arguments to `claude` (Claude Code) that add RustSDR for every project of this user.
pub fn claude_code_args(exe: &Path, url: &str) -> Vec<String> {
    [
        "mcp",
        "add",
        "--scope",
        "user",
        NAME,
        "--",
        &exe.display().to_string(),
        "mcp",
        "--connect",
        url,
    ]
    .map(str::to_string)
    .to_vec()
}

/// A command line to show or copy: `claude mcp add …`, arguments quoted where needed.
pub fn shell_line(program: &str, args: &[String]) -> String {
    let q = |a: &str| {
        if a.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@".contains(c))
        {
            a.to_string()
        } else {
            format!("\"{}\"", a.replace('"', "\\\""))
        }
    };
    std::iter::once(program.to_string())
        .chain(args.iter().map(|a| q(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Cursor's install link: the server entry as base64 JSON (cursor.com/docs, "MCP install links").
pub fn cursor_link(exe: &Path, url: &str) -> String {
    format!(
        "cursor://anysphere.cursor-deeplink/mcp/install?name={NAME}&config={}",
        percent(&base64(server(exe, url).to_string().as_bytes()))
    )
}

/// VS Code's install link: `vscode:mcp/install?` + URL-encoded `{"name", "command", "args"}`
/// (code.visualstudio.com/api/extension-guides/ai/mcp).
pub fn vscode_link(exe: &Path, url: &str) -> String {
    let mut entry = server(exe, url);
    entry["name"] = json!(NAME);
    entry["type"] = json!("stdio");
    format!("vscode:mcp/install?{}", percent(&entry.to_string()))
}

/// Opens a URL (including `cursor://` and `vscode:` links) with the system's handler.
pub fn open_url(url: &str) -> Result<(), String> {
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        // Unlike `start`, this does not treat `&` in the link as a command separator.
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    cmd.arg(url).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Runs `claude mcp add …` if Claude Code is installed (replacing an older RustSDR entry).
/// `Err(None)` when `claude` is not on the PATH.
pub fn run_claude_code(exe: &Path, url: &str) -> Result<String, Option<String>> {
    let run = |args: &[String]| std::process::Command::new("claude").args(args).output();
    _ = run(&["mcp", "remove", "--scope", "user", NAME].map(str::to_string));
    match run(&claude_code_args(exe, url)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(None),
        Err(e) => Err(Some(e.to_string())),
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()),
        Ok(o) => Err(Some(String::from_utf8_lossy(&o.stderr).trim().to_string())),
    }
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() {
                A[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// Percent-encodes everything but unreserved characters (as JavaScript's encodeURIComponent, stricter).
fn percent(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(percent("{\"a\": 1}/é"), "%7B%22a%22%3A%201%7D%2F%C3%A9");
    }

    #[test]
    fn links_and_commands() {
        let exe = Path::new("/Applications/RustSDR.app/Contents/MacOS/rustsdr");
        let url = local_url(7357);
        let cursor = cursor_link(exe, &url);
        assert!(
            cursor
                .starts_with("cursor://anysphere.cursor-deeplink/mcp/install?name=rustsdr&config=")
        );
        assert!(cursor.ends_with(&percent(&base64(server(exe, &url).to_string().as_bytes()))));
        assert!(vscode_link(exe, &url).starts_with("vscode:mcp/install?%7B%22"));
        assert_eq!(
            shell_line(
                "claude",
                &claude_code_args(Path::new("/My Apps/rustsdr"), &url)
            ),
            "claude mcp add --scope user rustsdr -- \"/My Apps/rustsdr\" mcp --connect http://127.0.0.1:7357/mcp"
        );
        let cfg: Value = serde_json::from_str(&config_json(exe, &url)).unwrap();
        assert_eq!(
            cfg["mcpServers"]["rustsdr"]["args"],
            json!(["mcp", "--connect", url])
        );
    }

    /// Never touches the real Claude Desktop config: a temporary folder only.
    #[test]
    fn claude_desktop_merge_keeps_other_servers_and_backs_up() {
        let dir = std::env::temp_dir().join(format!("rustsdr-mcp-install-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&dir);
        let cfg = dir.join("Claude").join("claude_desktop_config.json");
        let entry = server(Path::new("/x/rustsdr"), &local_url(7357));
        // No file yet: created, nothing to back up.
        assert_eq!(add_to_claude_desktop(&cfg, entry.clone()).unwrap(), None);
        let other = json!({ "mcpServers": { "files": { "command": "npx", "args": ["fs"] } }, "globalShortcut": "Ctrl+Space" });
        std::fs::write(&cfg, other.to_string()).unwrap();
        let backup = add_to_claude_desktop(&cfg, entry.clone())
            .unwrap()
            .expect("a backup");
        assert_eq!(
            serde_json::from_str::<Value>(&std::fs::read_to_string(&backup).unwrap()).unwrap(),
            other
        );
        let merged: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(merged["mcpServers"]["files"], other["mcpServers"]["files"]);
        assert_eq!(merged["mcpServers"]["rustsdr"], entry);
        assert_eq!(merged["globalShortcut"], "Ctrl+Space");
        // Broken JSON is left as it is.
        std::fs::write(&cfg, "{ not json").unwrap();
        assert!(add_to_claude_desktop(&cfg, entry).is_err());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "{ not json");
        _ = std::fs::remove_dir_all(&dir);
    }
}
