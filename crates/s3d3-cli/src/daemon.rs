use std::path::Path;

pub const MACOS_LABEL: &str = "dev.s3d3.daemon";
#[allow(dead_code)]
pub const WINDOWS_TASK_NAME: &str = "s3d3-daemon";

/// Pure generator for macOS `launchd` LaunchAgent plist XML.
pub fn render_macos_plist(
    exe: &str,
    port: u16,
    watch: bool,
    auto_compact: bool,
    default_root: Option<&str>,
    log_path: &str,
) -> String {
    let mut args = vec![
        exe.to_string(),
        "serve".to_string(),
        "--port".to_string(),
        port.to_string(),
    ];
    if watch {
        args.push("--watch".to_string());
    }
    if auto_compact {
        args.push("--auto-compact".to_string());
    }
    if let Some(root) = default_root.filter(|s| !s.trim().is_empty()) {
        args.push("--root".to_string());
        args.push(root.to_string());
    }
    let arg_xml = args
        .iter()
        .map(|a| format!("        <string>{}</string>", xml_escape(a)))
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{MACOS_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
{arg_xml}
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#,
        log = xml_escape(log_path)
    )
}

/// Pure generator for Linux `systemd --user` unit file.
#[allow(dead_code)]
pub fn render_linux_unit(
    exe: &str,
    port: u16,
    watch: bool,
    auto_compact: bool,
    default_root: Option<&str>,
) -> String {
    let mut cmd = format!("\"{exe}\" serve --port {port}");
    if watch {
        cmd.push_str(" --watch");
    }
    if auto_compact {
        cmd.push_str(" --auto-compact");
    }
    if let Some(root) = default_root.filter(|s| !s.trim().is_empty()) {
        cmd.push_str(&format!(" --root \"{root}\""));
    }
    format!(
        "[Unit]\nDescription=s3d3 Spec-Driven Development Daemon\nAfter=network.target\n\n[Service]\nExecStart={cmd}\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n"
    )
}

/// Pure generator for Windows Task Scheduler (`schtasks`) creation arguments.
#[allow(dead_code)]
pub fn render_windows_schtasks_args(
    exe: &str,
    port: u16,
    watch: bool,
    auto_compact: bool,
    default_root: Option<&str>,
) -> Vec<String> {
    let mut cmd = format!("\"{exe}\" serve --port {port}");
    if watch {
        cmd.push_str(" --watch");
    }
    if auto_compact {
        cmd.push_str(" --auto-compact");
    }
    if let Some(root) = default_root.filter(|s| !s.trim().is_empty()) {
        cmd.push_str(&format!(" --root \"{root}\""));
    }
    vec![
        "/Create".to_string(),
        "/F".to_string(),
        "/SC".to_string(),
        "ONLOGON".to_string(),
        "/TN".to_string(),
        WINDOWS_TASK_NAME.to_string(),
        "/TR".to_string(),
        cmd,
    ]
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn install(
    port: u16,
    watch: bool,
    auto_compact: bool,
    default_root: Option<&Path>,
) -> anyhow::Result<String> {
    let exe = std::env::current_exe()?.to_string_lossy().to_string();
    let root_str = default_root.map(|p| p.to_string_lossy().to_string());

    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME")?;
        let agents_dir = std::path::PathBuf::from(&home).join("Library/LaunchAgents");
        std::fs::create_dir_all(&agents_dir)?;
        let plist_path = agents_dir.join(format!("{MACOS_LABEL}.plist"));
        let log_dir = crate::workspaces::s3d3_home_dir();
        std::fs::create_dir_all(&log_dir)?;
        let log_path = log_dir.join("daemon.log").to_string_lossy().to_string();
        let plist = render_macos_plist(
            &exe,
            port,
            watch,
            auto_compact,
            root_str.as_deref(),
            &log_path,
        );
        std::fs::write(&plist_path, plist)?;
        let _ = std::process::Command::new("launchctl")
            .args(["unload", &plist_path.to_string_lossy()])
            .status();
        let status = std::process::Command::new("launchctl")
            .args(["load", "-w", &plist_path.to_string_lossy()])
            .status()?;
        if !status.success() {
            anyhow::bail!("launchctl load failed with status {status}");
        }
        return Ok(format!(
            "Installed & started macOS LaunchAgent at {} (http://127.0.0.1:{port}/)",
            plist_path.display()
        ));
    }

    #[cfg(target_os = "windows")]
    {
        let args = render_windows_schtasks_args(
            &exe,
            port,
            watch,
            auto_compact,
            root_str.as_deref(),
        );
        let status = std::process::Command::new("schtasks").args(&args).status()?;
        if !status.success() {
            anyhow::bail!("schtasks /Create failed with status {status}");
        }
        let _ = std::process::Command::new("schtasks")
            .args(["/Run", "/TN", WINDOWS_TASK_NAME])
            .status();
        return Ok(format!(
            "Installed & started Windows scheduled task '{WINDOWS_TASK_NAME}' (http://127.0.0.1:{port}/)"
        ));
    }

    #[cfg(target_os = "linux")]
    {
        let home = std::env::var("HOME")?;
        let unit_dir = std::path::PathBuf::from(&home).join(".config/systemd/user");
        std::fs::create_dir_all(&unit_dir)?;
        let unit_path = unit_dir.join("s3d3.service");
        let unit = render_linux_unit(&exe, port, watch, auto_compact, root_str.as_deref());
        std::fs::write(&unit_path, unit)?;
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        let status = std::process::Command::new("systemctl")
            .args(["--user", "enable", "--now", "s3d3.service"])
            .status()?;
        if !status.success() {
            anyhow::bail!("systemctl --user enable failed with status {status}");
        }
        return Ok(format!(
            "Installed & started systemd user service at {} (http://127.0.0.1:{port}/)",
            unit_path.display()
        ));
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (exe, root_str, port, watch, auto_compact);
        anyhow::bail!("daemon install is not supported on this OS; run `s3d3 serve --port {port}` directly");
    }
}

pub fn start() -> anyhow::Result<String> {
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("launchctl")
            .args(["start", MACOS_LABEL])
            .status()?;
        if !status.success() {
            anyhow::bail!("launchctl start failed with status {status}");
        }
        return Ok(format!("Started {MACOS_LABEL}"));
    }
    #[cfg(target_os = "windows")]
    {
        let status = std::process::Command::new("schtasks")
            .args(["/Run", "/TN", WINDOWS_TASK_NAME])
            .status()?;
        if !status.success() {
            anyhow::bail!("schtasks /Run failed with status {status}");
        }
        return Ok(format!("Started {WINDOWS_TASK_NAME}"));
    }
    #[cfg(target_os = "linux")]
    {
        let status = std::process::Command::new("systemctl")
            .args(["--user", "start", "s3d3.service"])
            .status()?;
        if !status.success() {
            anyhow::bail!("systemctl --user start failed with status {status}");
        }
        return Ok("Started s3d3.service".to_string());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    anyhow::bail!("unsupported OS")
}

pub fn stop() -> anyhow::Result<String> {
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("launchctl")
            .args(["stop", MACOS_LABEL])
            .status()?;
        if !status.success() {
            anyhow::bail!("launchctl stop failed with status {status}");
        }
        return Ok(format!("Stopped {MACOS_LABEL}"));
    }
    #[cfg(target_os = "windows")]
    {
        let status = std::process::Command::new("schtasks")
            .args(["/End", "/TN", WINDOWS_TASK_NAME])
            .status()?;
        if !status.success() {
            anyhow::bail!("schtasks /End failed with status {status}");
        }
        return Ok(format!("Stopped {WINDOWS_TASK_NAME}"));
    }
    #[cfg(target_os = "linux")]
    {
        let status = std::process::Command::new("systemctl")
            .args(["--user", "stop", "s3d3.service"])
            .status()?;
        if !status.success() {
            anyhow::bail!("systemctl --user stop failed with status {status}");
        }
        return Ok("Stopped s3d3.service".to_string());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    anyhow::bail!("unsupported OS")
}

pub fn status() -> anyhow::Result<String> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("launchctl")
            .args(["list", MACOS_LABEL])
            .output()?;
        return Ok(if out.status.success() {
            format!("running ({MACOS_LABEL})\n{}", String::from_utf8_lossy(&out.stdout))
        } else {
            format!("stopped / not installed ({MACOS_LABEL})")
        });
    }
    #[cfg(target_os = "windows")]
    {
        let out = std::process::Command::new("schtasks")
            .args(["/Query", "/TN", WINDOWS_TASK_NAME])
            .output()?;
        return Ok(if out.status.success() {
            String::from_utf8_lossy(&out.stdout).to_string()
        } else {
            format!("not installed ({WINDOWS_TASK_NAME})")
        });
    }
    #[cfg(target_os = "linux")]
    {
        let out = std::process::Command::new("systemctl")
            .args(["--user", "status", "s3d3.service", "--no-pager"])
            .output()?;
        return Ok(String::from_utf8_lossy(&out.stdout).to_string());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    anyhow::bail!("unsupported OS")
}

pub fn uninstall() -> anyhow::Result<String> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME")?;
        let plist_path = std::path::PathBuf::from(&home)
            .join("Library/LaunchAgents")
            .join(format!("{MACOS_LABEL}.plist"));
        let _ = std::process::Command::new("launchctl")
            .args(["unload", &plist_path.to_string_lossy()])
            .status();
        if plist_path.exists() {
            std::fs::remove_file(&plist_path)?;
        }
        return Ok(format!("Uninstalled {MACOS_LABEL}"));
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("schtasks")
            .args(["/Delete", "/F", "/TN", WINDOWS_TASK_NAME])
            .status();
        return Ok(format!("Uninstalled {WINDOWS_TASK_NAME}"));
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "disable", "--now", "s3d3.service"])
            .status();
        let home = std::env::var("HOME")?;
        let unit_path = std::path::PathBuf::from(&home).join(".config/systemd/user/s3d3.service");
        if unit_path.exists() {
            std::fs::remove_file(&unit_path)?;
        }
        return Ok("Uninstalled s3d3.service".to_string());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    anyhow::bail!("unsupported OS")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_generators_target_default_port_55500() {
        let plist = render_macos_plist(
            "/usr/local/bin/s3d3",
            55500,
            true,
            true,
            Some("/tmp/repo"),
            "/tmp/daemon.log",
        );
        assert!(plist.contains("dev.s3d3.daemon"));
        assert!(plist.contains("<string>55500</string>"));
        assert!(plist.contains("<string>--watch</string>"));
        assert!(plist.contains("<string>--auto-compact</string>"));

        let unit = render_linux_unit("/usr/local/bin/s3d3", 55500, true, false, None);
        assert!(unit.contains("serve --port 55500 --watch"));
        assert!(unit.contains("Restart=on-failure"));

        let win = render_windows_schtasks_args(
            "C:\\s3d3\\s3d3.exe",
            55500,
            true,
            true,
            None,
        );
        assert!(win.iter().any(|a| a == "ONLOGON"));
        assert!(win.iter().any(|a| a.contains("serve --port 55500 --watch --auto-compact")));
    }
}
