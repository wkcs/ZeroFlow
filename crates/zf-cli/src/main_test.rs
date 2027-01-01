use super::*;

#[test]
fn parse_minimal_6_plus_4_and_hidden_aliases() {
    assert!(matches!(
        Cli::try_parse_from(["zf", "status"]).unwrap().cmd,
        TopCmd::Status { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "read", "n1.spec"]).unwrap().cmd,
        TopCmd::Read { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "submit", "spec", "--content", "ok"])
            .unwrap()
            .cmd,
        TopCmd::Submit { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "note", "--kind", "wip", "--reset", "进度"])
            .unwrap()
            .cmd,
        TopCmd::Note { reset: true, .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "finish", "--output", "next", "--summary", "完成"])
            .unwrap()
            .cmd,
        TopCmd::Finish { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "block", "--reason", "缺依赖"])
            .unwrap()
            .cmd,
        TopCmd::Block { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "expand", "--target", "wave-execute"])
            .unwrap()
            .cmd,
        TopCmd::Expand { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "rework", "--target", "n1", "--reason", "返工"])
            .unwrap()
            .cmd,
        TopCmd::Rework { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from([
            "zf",
            "dispatch",
            "run",
            "--target",
            "n1",
            "--focus",
            "聚焦接口",
        ])
        .unwrap()
        .cmd,
        TopCmd::Dispatch { .. }
    ));
    // 隐藏兼容旧命令仍可正常解析
    assert!(matches!(
        Cli::try_parse_from(["zf", "context"]).unwrap().cmd,
        TopCmd::Context { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "artifact", "register", "--name", "spec", "--content", "x"])
            .unwrap()
            .cmd,
        TopCmd::Artifact { .. }
    ));
    // P2 扁平别名：zf review <artifact> / zf review request / zf trace summary
    assert!(matches!(
        Cli::try_parse_from(["zf", "review", "design-spec"])
            .unwrap()
            .cmd,
        TopCmd::Review {
            artifact: Some(_),
            sub: None,
            ..
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "review", "request", "--artifact", "design-spec"])
            .unwrap()
            .cmd,
        TopCmd::Review {
            sub: Some(ReviewCmd::Request { .. }),
            ..
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "trace", "summary"]).unwrap().cmd,
        TopCmd::Journal {
            sub: JournalCmd::Summary { .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from([
            "zf",
            "history",
            "read",
            "--limit",
            "5",
            "--include-tools",
            "--keyword",
            "auth",
        ])
        .unwrap()
        .cmd,
        TopCmd::History {
            sub: HistoryCmd::Read {
                limit: Some(5),
                include_tools: true,
                ..
            }
        }
    ));
}

#[test]
fn parse_remote_host_pair_serve_and_ctl_commands() {
    use zf_cli::remote_cmd::{HostCmd, PairSubCmd};

    assert!(matches!(
        Cli::try_parse_from(["zf", "host", "list"]).unwrap().cmd,
        TopCmd::Host {
            sub: HostCmd::List { .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "host", "add-ssh", "alice@devbox:2222"])
            .unwrap()
            .cmd,
        TopCmd::Host {
            sub: HostCmd::AddSsh { .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "host", "stop", "ssh:devbox", "--force"])
            .unwrap()
            .cmd,
        TopCmd::Host {
            sub: HostCmd::Stop { force: true, .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "host", "update", "ssh:devbox", "--force"])
            .unwrap()
            .cmd,
        TopCmd::Host {
            sub: HostCmd::Update { force: true, .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "host", "forward", "ssh:devbox", "8080:3000"])
            .unwrap()
            .cmd,
        TopCmd::Host {
            sub: HostCmd::Forward { .. }
        }
    ));

    // zf pair 参数与子命令解析（含 global --data-dir 位置兼容性）
    assert!(matches!(
        Cli::try_parse_from([
            "zf",
            "pair",
            "--enable",
            "--ttl",
            "300",
            "--allow-public",
            "--url",
            "wss://dev.example.com",
            "--data-dir",
            "/tmp/zf-home",
        ])
        .unwrap()
        .cmd,
        TopCmd::Pair(ref args)
            if args.enable
                && args.allow_public
                && args.ttl == Some(300)
                && args.sub.is_none()
                && args.data_dir.is_some()
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "pair", "list", "--data-dir", "/tmp/zf-home"])
            .unwrap()
            .cmd,
        TopCmd::Pair(ref args)
            if matches!(args.sub, Some(PairSubCmd::List)) && args.data_dir.is_some()
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "pair", "revoke", "dev-abc123"])
            .unwrap()
            .cmd,
        TopCmd::Pair(ref args)
            if matches!(args.sub, Some(PairSubCmd::Revoke { ref id }) if id == "dev-abc123")
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "pair", "reset-identity"])
            .unwrap()
            .cmd,
        TopCmd::Pair(ref args) if matches!(args.sub, Some(PairSubCmd::ResetIdentity))
    ));
    // --allow-public 与 --refuse-public 必须互斥
    assert!(Cli::try_parse_from(["zf", "pair", "--allow-public", "--refuse-public"]).is_err());

    // zf serve --listen 参数解析与互斥校验
    assert!(matches!(
        Cli::try_parse_from([
            "zf",
            "serve",
            "--listen",
            "0.0.0.0:17860",
            "--allow-public",
            "--pairing-address",
            "wss://dev.example.com",
        ])
        .unwrap()
        .cmd,
        TopCmd::Serve {
            listen: Some(_),
            allow_public: true,
            refuse_public: false,
            pairing_address: Some(_),
            ..
        }
    ));
    assert!(Cli::try_parse_from(["zf", "serve", "--attach", "--listen", "127.0.0.1:0"]).is_err());
    assert!(Cli::try_parse_from([
        "zf",
        "serve",
        "--listen",
        "127.0.0.1:0",
        "--allow-public",
        "--refuse-public",
    ])
    .is_err());
    // --info 与监听参数必须互斥
    assert!(Cli::try_parse_from(["zf", "serve", "--info", "--listen", "127.0.0.1:0"]).is_err());
    assert!(Cli::try_parse_from(["zf", "serve", "--info", "--allow-public"]).is_err());
    assert!(Cli::try_parse_from(["zf", "serve", "--info", "--refuse-public"]).is_err());
    assert!(Cli::try_parse_from([
        "zf",
        "serve",
        "--info",
        "--pairing-address",
        "wss://dev.example.com",
    ])
    .is_err());

    // zf ctl --host 支持子命令前与子命令后两种书写顺序
    assert!(matches!(
        Cli::try_parse_from(["zf", "ctl", "--host", "ssh:devbox", "overview"])
            .unwrap()
            .cmd,
        TopCmd::Ctl {
            host: Some(ref h),
            ..
        } if h == "ssh:devbox"
    ));
    assert!(matches!(
        Cli::try_parse_from(["zf", "ctl", "overview", "--host", "pair:inst-1"])
            .unwrap()
            .cmd,
        TopCmd::Ctl {
            host: Some(ref h),
            ..
        } if h == "pair:inst-1"
    ));
}
