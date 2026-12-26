use std::process::Command;

#[test]
fn help_and_suggestions_follow_the_invoking_terminal() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_locall"))
            .env("LOCALL_LANG", "zh-CN")
            .args(["service", "add"])
            .args(args)
            .output()
            .unwrap()
    };
    let zh = run(&["--help"]);
    assert!(String::from_utf8_lossy(&zh.stdout).contains("添加要共享的服务"));
    let en = run(&["--lang=en", "--help"]);
    assert!(String::from_utf8_lossy(&en.stdout).contains("Add a service to share"));
    let typo = run(&["--nme"]);
    let error = String::from_utf8_lossy(&typo.stderr);
    assert_eq!(typo.status.code(), Some(2));
    assert!(error.contains("无法识别参数") && error.contains("--name"));
}

// Linux honors XDG_CONFIG_HOME. Keep the test out of the developer's real preferences.
#[cfg(target_os = "linux")]
#[test]
fn cli_language_survives_new_processes_and_temporary_overrides() {
    let config = tempfile::tempdir().unwrap();
    let run = |args: &[&str], env: Option<&str>| {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_locall"));
        cli.env("XDG_CONFIG_HOME", config.path())
            .env("LOCALL_DATA_DIR", config.path().join("node"))
            .env_remove("LOCALL_LANG")
            .env("LC_ALL", "C")
            .env_remove("LANGUAGE");
        if let Some(lang) = env {
            cli.env("LOCALL_LANG", lang);
        }
        let output = cli.args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(run(&["lang", "zh-CN"], None).contains("「简体中文」"));
    assert!(run(&["--help"], None).contains("选择命令行默认语言"));
    assert!(run(&["--help"], Some("en")).contains("Choose the default CLI language"));
    let status = run(&["lang", "--json"], Some("en"));
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["preference"], "zh-CN");
    assert_eq!(status["effective"], "en");
    assert_eq!(status["source"], "LOCALL_LANG");
    assert!(run(&["lang"], None).contains("简体中文"));
    run(&["lang", "auto"], None);
    assert!(run(&["--help"], None).contains("Choose the default CLI language"));
    assert!(!config.path().join("node").exists());
}
