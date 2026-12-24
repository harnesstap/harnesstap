//! `trackDesktopStartup`, sent as the CLI sends its own events: nothing without consent.

struct PostHog;

impl telemetry_rs::Transport for PostHog {
    fn send(&mut self, url: &str, body: &str) {
        let (url, body) = (url.to_string(), body.to_string());
        std::thread::spawn(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_global(Some(std::time::Duration::from_millis(800)))
                .http_status_as_error(false)
                .build()
                .into();
            let _ = agent
                .post(&url)
                .header("content-type", "application/json")
                .send(body.as_str());
        });
    }
}

pub fn track_startup(harnesstap_dir: &str, version: &str) {
    let argv: Vec<String> = std::env::args().collect();
    let env = |name: &str| std::env::var(name).ok();
    let now = || {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        models_rs::iso_from_millis(i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
    };
    telemetry_rs::track_desktop_startup(&mut telemetry_rs::Startup {
        harnesstap_dir,
        env: &env,
        exec_path: argv.first().map_or("", String::as_str),
        argv: &argv,
        stdout_is_tty: false,
        version,
        platform: telemetry_rs::node_platform(),
        now: &now,
        new_uuid: &mut || uuid::Uuid::new_v4().to_string(),
        transport: &mut PostHog,
        stderr: &mut std::io::sink(),
    });
}
