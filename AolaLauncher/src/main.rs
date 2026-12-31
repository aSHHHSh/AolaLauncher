// Keep the CLI and the native panel on the same snapshot and v1 recording schema.
#[path = "../upstream/ruffle/desktop/src/insight.rs"]
mod insight;
mod entry;
#[path = "../upstream/ruffle/desktop/src/recording.rs"]
mod recording;
use std::io::{BufRead, BufReader, Write};

use std::{env, error::Error, ffi::OsString, fs, path::PathBuf, process::{Command, ExitCode, Stdio}};

const LOGIN_PAGE: &str = "https://account.100bt.com/game/auth/login.html?gameName=aola&redirect=https%3A%2F%2Faola.100bt.com%2Fplay%2Fplay.html%3FwebLogin_src%3D%26webLogin_site%3D&action=login&platform=100bt&showReturn=false";

#[cfg(windows)]
fn name_launcher_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleProcessList(processes: *mut u32, count: u32) -> u32;
        fn SetConsoleTitleW(title: *const u16) -> i32;
    }
    // Leave a parent shell's title intact when invoked from a terminal.
    let mut pid = 0;
    // SAFETY: pid is writable for one DWORD. Only consume it on a single match.
    if unsafe { GetConsoleProcessList(&mut pid, 1) } == 1 && pid == std::process::id() {
        let title: Vec<u16> = include_str!("../assets/aola-title.txt")
            .trim()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: the vector stays live for the call and ends in a NUL.
        unsafe { SetConsoleTitleW(title.as_ptr()) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaunchMode {
    Default,
    Dx12At60,
    Dx12At60Fsr1,
}

fn split_launch_mode(args: &[OsString]) -> (LaunchMode, &[OsString]) {
    match args {
        [flag, rest @ ..] if flag == "--dx12-60" => (LaunchMode::Dx12At60, rest),
        [flag, rest @ ..] if flag == "--dx12-60-fsr1" => (LaunchMode::Dx12At60Fsr1, rest),
        rest => (LaunchMode::Default, rest),
    }
}

fn run(mode: LaunchMode, args: &[OsString]) -> Result<(), Box<dyn Error>> {
    let bin = env::current_exe()?.parent().ok_or("找不到程序目录")?.join("ruffle_desktop.exe");
    match args {
        [cmd, file, rest @ ..] if cmd == "replay" => {
            let selected = match rest {
                [] => None,
                [flag, n] if flag == "--frame" => Some(n.to_str().ok_or("序号格式错误")?.parse::<u64>()?),
                _ => return Err("用法：replay 文件 [--frame 序号]".into()),
            };
            let mut reader = BufReader::new(fs::File::open(file)?);
            loop {
                let buf = reader.fill_buf()?;
                if buf.is_empty() { return Err("回放文件为空".into()); }
                let spaces = buf.iter().take_while(|c| c.is_ascii_whitespace()).count();
                if spaces == 0 { break; }
                reader.consume(spaces);
            }
            if reader.fill_buf()?.first() == Some(&b'[') {
                if selected.is_some_and(|n| n != 1) { return Err("单快照仅有第 1 条".into()); }
                let data = serde_json::from_reader(reader)?;
                println!("{}", serde_json::to_string_pretty(&insight::snapshot(&data)?)?);
            } else {
                recording::replay(reader, selected, std::io::stdout().lock())?;
            }
        }
        [] => {
            #[cfg(windows)]
            name_launcher_console();
            let runs = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("缺少本地数据目录")?).join("AolaLauncherDev/Runs");
            fs::create_dir_all(&runs)?;
            let run = runs.join(format!("{}-{}",std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis(),std::process::id()));
            fs::create_dir(&run)?;
            let log = run.join("stages.log");
            let movie = entry::official_movie(&log)?;
            let curl = PathBuf::from(env::var_os("SystemRoot").ok_or("缺少系统目录")?).join("System32/curl.exe");
            let mut stages = fs::OpenOptions::new().append(true).open(&log)?;
            writeln!(stages,"downloading official entry SWF")?;
            let data = Command::new(curl).args(["--disable","--silent","--show-error","--fail","--max-time","12","--retry","4","--retry-all-errors","--retry-max-time","45","--proto","=https",&movie]).output()?;
            let cache = runs.join("start~2107300001.swf");
            let known = movie == "https://aola.100bt.com/play/start~2107300001.swf";
            let bytes = if !data.status.success() {
                let error = format!("官方 Flash 入口下载失败（curl {:?}）：{}",data.status.code(),String::from_utf8_lossy(&data.stderr));
                writeln!(stages,"{error}")?;
                let digest = "51cf285ad9800adce78da174191d1ecfb676669c8ce403c0cbef6b95a24e9d72";
                let certutil = PathBuf::from(env::var_os("SystemRoot").ok_or("缺少系统目录")?).join("System32/certutil.exe");
                if !known || !cache.is_file() {return Err(error.into());}
                let checked = Command::new(certutil).arg("-hashfile").arg(&cache).arg("SHA256").output()?;
                if !checked.status.success() || !String::from_utf8_lossy(&checked.stdout).lines().any(|l| l.trim().eq_ignore_ascii_case(digest)) {return Err(error.into());}
                writeln!(stages,"using verified cached official SWF for same URL")?;
                fs::read(&cache)?
            } else {
                if data.stdout.len()<8 || !matches!(&data.stdout[..3],b"FWS"|b"CWS"|b"ZWS") {return Err("官方入口返回的内容不是 SWF".into());}
                if known { let _ = fs::write(cache,&data.stdout); }
                data.stdout
            };
            let file = run.join("start.swf");
            fs::write(&file,bytes)?;
            writeln!(stages,"official entry SWF ready; starting Ruffle")?;
            let fresh_login = env::var_os("AOLA_DIAGNOSTIC_FRESH_LOGIN").is_some_and(|value| value == "1");
            let pending_session = if fresh_login {
                writeln!(stages, "opening isolated diagnostic web login")?;
                let mut login = Command::new(bin.with_file_name("aola-login.exe"));
                login.env("AOLA_LOGIN_TARGET", LOGIN_PAGE)
                    .env("AOLA_LOGIN_STAGE_LOG", &log)
                    .env("AOLA_LOGIN_PROFILE", run.join("WebProfile"));
                let result = login.output()?;
                if !result.status.success() || result.stdout.is_empty() {
                    writeln!(stages, "login window returned no session")?;
                    return Err("登录未完成：请重新双击启动器，并在登录窗口里完成登录".into());
                }
                Some(result.stdout)
            } else {
                writeln!(stages, "starting native game entry without a web session")?;
                None
            };
            // The game server lives behind a TCP socket. Ruffle defaults to SocketMode::Ask,
            // which pops a confirmation nobody clicks in a launcher, so the connection fails and
            // the game kicks the player out ("被吸出星球") and asks to reopen play.html.
            // The official client never prompts either, so allow it outright.
            let player_log = run.join("ruffle.log");
            let out = fs::OpenOptions::new().create(true).append(true).open(&player_log)?;
            let err = out.try_clone()?;
            let filter = if memory_probe_enabled() {
                "off,aola_transport=info,aola_battle=info,aola_attr_diag=info,aola_perf=info,aola_memory=debug,aola_mem_summary=info,ruffle_core::avm2=error"
            } else {
                "off,aola_transport=info,aola_battle=info,aola_attr_diag=info,aola_perf=info,aola_mem_summary=info,ruffle_core::avm2=error"
            };
            let filter = if env::var_os("AOLA_APPEARANCE_TRACE").is_some_and(|value| value == "1") {
                format!("{filter},aola_appearance=info")
            } else {
                filter.to_owned()
            };
            // Opt-in local performance runs can confirm a rejected HD atlas
            // without enabling the broader appearance or network diagnostics.
            let filter = if env::var_os("AOLA_PERF_DIR").is_some() {
                format!("{filter},ruffle_core::aola_spine=warn")
            } else {
                filter
            };
            let mut player = Command::new(bin);
            configure_player(&mut player, mode);
            player.env("AOLA_LOGIN_STAGE_LOG",&log).env("AOLA_START_URL",&movie)
                .env("AOLA_START_FILE",&file)
                .env_remove("AOLA_SESSION_STDIN")
                .env_remove("AOLA_SESSION_FILE")
                .env("RUST_LOG",filter)
                .arg("--tcp-connections").arg("allow")
                .arg("--dummy-external-interface").arg(movie)
                .stdout(Stdio::from(out)).stderr(Stdio::from(err));
            if let Some(session) = pending_session {
                let mut child = player.stdin(Stdio::piped()).env("AOLA_SESSION_STDIN", "1").spawn()?;
                child.stdin.take().ok_or("无法建立会话交接管道")?.write_all(&session)?;
            } else {
                player.spawn()?;
            }
        }
        [cmd, file] if cmd == "play" => {
            let path = PathBuf::from(file).canonicalize()?;
            let root = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("缺少本地数据目录")?);
            let run = root.join("AolaLauncherDev/Runs").join(format!(
                "offline-{}-{}",
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis(),
                std::process::id()
            ));
            fs::create_dir_all(&run)?;
            let log = fs::File::create(run.join("ruffle.log"))?;
            let mut player = Command::new(bin);
            configure_player(&mut player, mode);
            player
                .env("AOLA_LOCAL_UI", "1")
                .env("AOLA_LOGIN_STAGE_LOG", run.join("stages.log"))
                .env("RUST_LOG", if memory_probe_enabled() {
                    "off,aola_battle=info,aola_memory=debug"
                } else {
                    "off,aola_battle=info"
                })
                .arg("--dummy-external-interface").arg(path)
                .stdout(log.try_clone()?).stderr(log)
                .spawn()?;
        }
        _ => return Err("用法：xingqi-launcher [--dx12-60 | --dx12-60-fsr1] [play 本地.swf | replay 战斗快照.json]".into()),
    }
    Ok(())
}

fn memory_probe_enabled() -> bool {
    env::var_os("AOLA_MEMORY_PROBE").is_some_and(|value| value == "1")
}

fn configure_player(player: &mut Command, mode: LaunchMode) {
    if cfg!(windows) && env::var_os("MIMALLOC_PURGE_DELAY").is_none() {
        player.env("MIMALLOC_PURGE_DELAY", "0");
    }
    for (key, value) in [
        ("AOLA_GC_EARLIER", "1"),
        ("AOLA_IDLE_TEXTURE_EXPIRY", "1"),
        ("AOLA_DISPLAY_CACHE", "1"),
    ] {
        if env::var_os(key).is_none() {
            player.env(key, value);
        }
    }
    if matches!(mode, LaunchMode::Dx12At60 | LaunchMode::Dx12At60Fsr1) {
        player.args(["--graphics", "dx12"]).env("XINGQI_SESSION_FPS", "60");
        if mode == LaunchMode::Dx12At60Fsr1 {
            player.env("XINGQI_SESSION_FSR1", "1");
        }
    } else if cfg!(windows) && env::var_os("XINGQI_SESSION_DLSS").is_some_and(|v| v == "1") {
        player.args(["--graphics", "dx12", "--power", "high"]);
    } else if memory_probe_enabled() {
        if let Some(backend) = env::var("AOLA_DIAGNOSTIC_GRAPHICS").ok()
            .filter(|backend| matches!(backend.as_str(), "dx12" | "vulkan" | "gl"))
        {
            player.args(["--graphics", backend.as_str()]);
        }
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn dx12_sessions_only_enable_fsr1_with_the_explicit_flag() {
        for (flag, fsr1) in [("--dx12-60", false), ("--dx12-60-fsr1", true)] {
            let args = [OsString::from(flag)];
            let (mode, rest) = split_launch_mode(&args);
            assert!(rest.is_empty());
            let mut player = Command::new("ruffle_desktop.exe");
            configure_player(&mut player, mode);
            assert!(player.get_args().eq(["--graphics", "dx12"]));
            assert!(player.get_envs().any(|(k, v)| k == "XINGQI_SESSION_FPS" && v.is_some_and(|v| v == "60")));
            let fsr = player.get_envs().find(|(k, _)| *k == "XINGQI_SESSION_FSR1");
            assert_eq!(fsr.and_then(|(_, v)| v).and_then(|v| v.to_str()), fsr1.then_some("1"));
        }
    }

    #[test]
    fn offline_play_keeps_its_arguments_and_normal_launch_has_no_overrides() {
        let args = ["--dx12-60-fsr1", "play", "本地 文件.swf"].map(OsString::from);
        let (mode, rest) = split_launch_mode(&args);
        assert_eq!(mode, LaunchMode::Dx12At60Fsr1);
        assert_eq!(rest, &args[1..]);
        let (mode, original) = split_launch_mode(rest);
        assert_eq!(mode, LaunchMode::Default);
        assert_eq!(original, rest);
        assert_eq!(split_launch_mode(&[]).0, LaunchMode::Default);
        let mut player = Command::new("ruffle_desktop.exe");
        configure_player(&mut player, mode);
        assert!(!player.get_envs().any(|(k, _)| k == "XINGQI_SESSION_FPS" || k == "XINGQI_SESSION_FSR1"));
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (mode, args) = split_launch_mode(&args);
    match run(mode, args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            if args.is_empty() || mode != LaunchMode::Default {
                eprintln!("请检查网络，按回车关闭后重新双击启动器重试。");
                let _ = std::io::stdin().read_line(&mut String::new());
            }
            ExitCode::FAILURE
        }
    }
}
