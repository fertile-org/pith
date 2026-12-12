use pith_core::inbox::read_all;
use pith_core::kb::Kb;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn simultaneous_add_processes_lose_nothing() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("kb");
    let kb = Kb::init(&root, "Hung", &[]).unwrap();
    let payloads: Vec<String> =
        (0..8).map(|i| format!("marker-{i}\n{}\nend-{i}", format!("line {i} Lộc\n").repeat(1500))).collect();
    assert!(payloads.iter().all(|p| p.len() > 8 * 1024));
    let children: Vec<_> = payloads
        .iter()
        .map(|p| {
            let mut c = Command::new(env!("CARGO_BIN_EXE_pith"))
                .args(["--kb", root.to_str().unwrap(), "add", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let mut stdin = c.stdin.take().unwrap();
            let p = p.clone();
            let w = std::thread::spawn(move || stdin.write_all(p.as_bytes()).unwrap());
            (c, w)
        })
        .collect();
    for (mut c, w) in children {
        w.join().unwrap();
        assert!(c.wait().unwrap().success());
    }
    let all = read_all(&kb).unwrap();
    assert_eq!(all.len(), 8);
    for p in &payloads {
        assert_eq!(all.iter().filter(|n| &n.text == p).count(), 1);
    }
}
