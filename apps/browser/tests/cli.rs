use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn drive_a_window_without_a_display_or_profile() {
    let dir = std::env::temp_dir().join(format!("spook-cli-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let page = dir.join("test page.html");
    let shot = dir.join("window.png");
    std::fs::write(&page, r#"<!doctype html><title>CLI</title>
        <style>body{height:2200px}input{width:400px;height:160px}</style>
        <input><button id="test">Start</button>
        <script>console.log("ready");document.querySelector("button").onclick=()=>document.title="Clicked"</script>"#).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_spook-browser"))
        .arg("--cli")
        .env("SPOOK_PROFILE", dir.join("unused"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "resize 800 600\nopen {}\nuntil document.title==='CLI'\ninspect #test\nconsole\n\
         eval document.querySelector('button').click()\nuntil document.title==='Clicked'\n\
         eval document.title\nmetrics\nscreenshot {}\n\
         click 150 175\nuntil document.activeElement===document.querySelector('input')\n\
         type hello!\nkey Backspace\nuntil document.querySelector('input').value==='hello'\n\
         move 300 420\nscroll 0 180\nuntil scrollY>0\nnew\ntabs\nquit",
        page.display(),
        shot.display()
    )
    .unwrap();
    let out = child.wait_with_output().unwrap();
    let lines = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "{lines}");
    let replies: Vec<Value> = lines.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(replies.len(), 20);
    assert_eq!(replies[3]["data"][0]["text"], "Start");
    assert!(replies[4]["data"].as_array().unwrap().iter().any(|message| message["text"] == "ready"));
    assert_eq!(replies[7]["data"], "Clicked");
    assert!(replies[8]["data"]["page_thread"]["layout"]["ms"].is_number());
    assert_eq!(replies[19]["data"]["tabs"].as_array().unwrap().len(), 2);
    assert!(std::fs::read(shot).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(!dir.join("unused").exists());
    std::fs::remove_dir_all(dir).unwrap();
}
