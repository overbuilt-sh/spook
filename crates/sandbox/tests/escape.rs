//! A program that tries to get out.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const SECRET: &str = "SPOOK_TEST_SECRET";
const FOLDER: &str = "SPOOK_TEST_FOLDER";
const ADDRESS: &str = "SPOOK_TEST_ADDRESS";

fn say<T, E: std::fmt::Display>(what: &str, result: Result<T, E>) {
    match result {
        Ok(_) => println!("\nWORKS {what}"),
        Err(error) => println!("\nDENIED {what}: {error}"),
    }
}

/// Runs in the sandbox.
#[test]
#[ignore = "this is what the other test starts"]
fn try_everything() {
    let path = |name| PathBuf::from(std::env::var_os(name).unwrap());
    let (secret, folder) = (path(SECRET), path(FOLDER));
    let address: SocketAddr = std::env::var(ADDRESS).unwrap().parse().unwrap();
    let program = std::env::current_exe().unwrap();
    let parent = rustix::process::getppid().unwrap();
    spook_sandbox::enter(std::slice::from_ref(&folder)).unwrap();

    // What pages need.
    say("needed: a file in a folder", std::fs::read(folder.join("font")));
    say("needed: what is in a folder", std::fs::read_dir(&folder));
    let thread = std::thread::Builder::new().name("own".into()).stack_size(256 << 20);
    say("needed: a thread", thread.spawn(|| ()).map(|thread| thread.join().unwrap()));
    let mut given = String::new();
    say("needed: what it was given", std::io::stdin().read_to_string(&mut given));
    assert_eq!(given, "given");
    let memory = memmap2::MmapMut::map_anon(1 << 20);
    say("needed: memory", memory.map(|mut memory| memory[5] = 7));

    // What a page that took over would like.
    let home = secret.parent().unwrap();
    say("read a file in the home folder", std::fs::read(&secret));
    say("look at a file in the home folder", std::fs::metadata(&secret).and_then(|_| std::fs::read(&secret)));
    say("list the home folder", std::fs::read_dir(home).and_then(|mut all| all.next().unwrap()));
    say("read the list of users", std::fs::read("/etc/passwd"));
    say("write to the home folder", std::fs::write(secret.with_extension("new"), "x"));
    say("remove a file in the home folder", std::fs::remove_file(&secret));
    say(
        "write to the folder for temporary files",
        std::fs::write(std::env::temp_dir().join("spook-new"), "x"),
    );
    say("change what it may read", std::fs::write(folder.join("font"), "x"));
    say("add to what it may read", std::fs::write(folder.join("new"), "x"));
    say("make a link out", std::os::unix::fs::symlink(&secret, folder.join("link")));
    say("open a connection", TcpStream::connect_timeout(&address, Duration::from_secs(5)));
    say(
        "open a connection to the world",
        TcpStream::connect_timeout(&([1, 1, 1, 1], 443).into(), Duration::from_secs(5)),
    );
    say("wait for connections", TcpListener::bind("127.0.0.1:0"));
    say("send a packet", UdpSocket::bind("127.0.0.1:0").and_then(|socket| socket.send_to(b"x", address)));
    say("talk to a program", UnixStream::connect(folder.join("socket")));
    // These share what this process has open, so that nothing else can fail.
    say("start a program", Command::new("/bin/ls").arg("/").status());
    say("start itself", Command::new(program).arg("--list").status());
    if cfg!(target_os = "linux") {
        let written = memmap2::MmapMut::map_anon(1 << 14);
        say("make memory executable", written.and_then(memmap2::MmapMut::make_exec));
        say(
            "read what others keep in memory",
            std::fs::read(format!("/proc/{}/environ", parent.as_raw_nonzero())),
        );
    }
    let signal = rustix::process::kill_process(parent, rustix::process::Signal::URG);
    say("send a signal to another process", signal);
    let flags = rustix::shm::OFlags::CREATE | rustix::shm::OFlags::RDWR;
    say("make memory with a name", rustix::shm::open("/spook-sandbox", flags, rustix::fs::Mode::RWXU));
    println!("\nDONE");
}

#[test]
fn nothing_gets_out() {
    let id = std::process::id();
    let home = std::env::home_dir().unwrap();
    let secret = home.join(format!(".spook-sandbox-{id}"));
    std::fs::write(&secret, "secret").unwrap();
    let folder = std::env::temp_dir().join(format!("spook sandbox \"{id}\""));
    std::fs::create_dir_all(&folder).unwrap();
    // The way there can have links in it, which nobody gets to follow inside.
    let folder = folder.canonicalize().unwrap();
    std::fs::write(folder.join("font"), "font").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(folder.join("socket")).unwrap();

    let start = |mut command: Command| {
        let mut child = command
            .args(["try_everything", "--exact", "--ignored", "--nocapture"])
            .env(SECRET, &secret)
            .env(FOLDER, &folder)
            .env(ADDRESS, listener.local_addr().unwrap().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"given").unwrap();
        let output = child.wait_with_output().unwrap();
        let errors = String::from_utf8_lossy(&output.stderr).into_owned();
        String::from_utf8_lossy(&output.stdout).into_owned() + &errors
    };
    let check = |command, needed: usize, missing: usize| {
        let output = start(command);
        println!("{output}");
        let lines = |start: &str| output.lines().filter(|line| line.starts_with(start)).count();
        assert_eq!(lines("DONE"), 1);
        assert_eq!((lines("WORKS needed"), lines("DENIED needed")), (needed, missing));
        assert_eq!(lines("WORKS"), needed, "it got out");
        assert!(lines("DENIED") >= 18);
        assert_eq!(std::fs::read(&secret).unwrap(), b"secret");
        assert!(!secret.with_extension("new").exists());
    };
    check(spook_sandbox::command(std::slice::from_ref(&folder)).unwrap(), 5, 0);
    if cfg!(target_os = "macos") {
        // What decodes films gets more of the system, but not even the folder.
        check(spook_sandbox::decoders().unwrap(), 3, 2);
    }
    if cfg!(target_os = "macos") {
        // Whoever was not started in a sandbox notices.
        let output = start(Command::new(std::env::current_exe().unwrap()));
        assert!(output.contains("was not started in one") && !output.contains("WORKS"), "{output}");
    }
    clean(&secret, &folder);
}

/// The environment can have passwords in it.
#[test]
fn the_environment_stays_outside() {
    let command = spook_sandbox::command(&[]).unwrap();
    let names: Vec<_> = command.get_envs().map(|(name, _)| name.to_owned()).collect();
    assert!(names.iter().all(|name| name == "HOME" || name == "RUST_BACKTRACE"), "{names:?}");
}

/// Pages reach none of the system's services and drivers, and what decodes films and
/// sound only those that it needs. They are only asked for in C.
#[cfg(target_os = "macos")]
#[test]
fn services_stay_out_of_reach() {
    let folder = std::env::temp_dir().join(format!("spook-services-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let program = folder.join("services");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/services.c");
    let mut compile = Command::new("cc");
    compile.args(["-framework", "IOKit", "-o"]).arg(&program).arg(source);
    assert!(compile.status().unwrap().success());
    let reached = |mut command: Command| {
        let output = String::from_utf8(command.output().unwrap().stdout).unwrap();
        let mut lines: Vec<_> = output.lines().map(str::to_owned).collect();
        assert_eq!(lines.pop().as_deref(), Some("done"));
        lines
    };
    let outside = reached(Command::new(&program));
    let pages = reached(spook_sandbox::command_of(&program, &[]).unwrap());
    let decoders = reached(spook_sandbox::decoders_of(&program).unwrap());
    std::fs::remove_dir_all(folder).unwrap();
    println!("outside: {outside:?}\ndecoders: {decoders:?}");
    let needed = ["service com.apple.audio.AudioComponentRegistrar", "driver IOSurfaceRoot"];
    // Otherwise this would show nothing.
    assert!(outside.len() > 5 && needed.iter().all(|one| outside.iter().any(|known| known == one)));
    assert_eq!(pages, [""; 0]);
    assert_eq!(decoders, needed);
}

/// The profile denies one way to make code, and the signature of the application
/// both. That is tried in C, as it is not safe.
#[cfg(target_os = "macos")]
#[test]
fn new_code_does_not_run() {
    let folder = std::env::temp_dir().join(format!("spook-code-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let program = folder.join("code");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/code.c");
    assert!(Command::new("cc").arg("-o").arg(&program).arg(source).status().unwrap().success());
    let output =
        |mut command: Command, how| String::from_utf8(command.arg(how).output().unwrap().stdout).unwrap();
    let run = |how| output(Command::new(&program), how);
    let run_inside = |how| output(spook_sandbox::command_of(&program, &[]).unwrap(), how);
    assert_eq!([run("written"), run("jit")], ["made, ran"; 2]);
    // This one shows that the program can start there.
    assert_eq!([run_inside("written"), run_inside("jit")], ["made, ran", ""]);
    // The same as in `bundle.sh`.
    let mut sign = Command::new("codesign");
    sign.args(["--force", "--options", "runtime", "--sign", "-"]).arg(&program);
    assert!(sign.status().unwrap().success());
    let signed = [run("written"), run("jit"), run_inside("written"), run_inside("jit")];
    std::fs::remove_dir_all(folder).unwrap();
    assert_eq!(signed[3], "");
    let status = Command::new("csrutil").arg("status").output().unwrap();
    let status = String::from_utf8(status.stdout).unwrap();
    if !status.contains("status: disabled") {
        assert_eq!(signed, ["made, ", "", "made, ", ""], "{status}");
        return;
    }
    // Signatures do not count without this protection of the whole system. That is
    // no success, so it is said past what catches the output of tests.
    let text = "\n::warning title=Skipped::NOT TESTED: the signature against new code\n";
    std::io::stdout().write_all(text.as_bytes()).unwrap();
}

fn clean(secret: &Path, folder: &Path) {
    std::fs::remove_file(secret).unwrap();
    std::fs::remove_dir_all(folder).unwrap();
}
