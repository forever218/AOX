use std::collections::BTreeMap;

use aox_config::{AoxConfig, ConfigSource, ConfigSources};
use tempfile::TempDir;

#[test]
fn defaults_are_stable() {
    let (config, origins) = AoxConfig::load(&ConfigSources::default()).unwrap();
    assert_eq!(config.provider.name, "mock");
    assert_eq!(config.agent.max_turns, 0);
    assert_eq!(config.agent.max_steps, 100);
    assert_eq!(config.agent.sandbox_mode, None);
    assert_eq!(config.agent.idle_timeout_ms, 90_000);
    assert_eq!(config.agent.max_output_tokens, None);
    assert_eq!(config.agent.reasoning_effort, None);
    assert!(config.provider.headers.is_empty());
    assert_eq!(config.provider.request_timeout_ms, None);
    assert_eq!(config.session.retention_days, 30);
    assert!(config.compaction.enabled);
    assert_eq!(config.compaction.retain_percent, 16);
    assert_eq!(config.compaction.max_summary_tokens, 20_000);
    assert!(origins.is_empty());
    assert!(AoxConfig::schema().is_object());
}

#[test]
fn project_config_cannot_set_session_retention() {
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("project.toml");
    std::fs::write(
        &project,
        "[session]
retention_days = 1
",
    )
    .unwrap();
    let error = AoxConfig::load(&ConfigSources {
        project: Some(project),
        ..ConfigSources::default()
    })
    .unwrap_err();
    assert_eq!(error.origin, ConfigSource::Project);
    assert!(error.message.contains("cannot set session retention"));
}

#[test]
fn session_retention_days_parse_and_zero_means_unlimited() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(&user, "[session]\nretention_days = 7\n").unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(config.session.retention_days, 7);

    let user = temp.path().join("unlimited.toml");
    std::fs::write(&user, "[session]\nretention_days = 0\n").unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(config.session.retention_days, 0);
}

#[test]
fn source_precedence_and_interpolation() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    let project = temp.path().join("project.toml");
    std::fs::write(
        &user,
        "[provider]\nname = \"user\"\nmodel = \"${MODEL_NAME}\"\n",
    )
    .unwrap();
    std::fs::write(&project, "[compaction]\nretain_percent = 20\n").unwrap();
    let mut environment = BTreeMap::new();
    environment.insert("MODEL_NAME".to_string(), "from-env".to_string());
    let mut launch = BTreeMap::new();
    launch.insert("locale".to_string(), "zh-CN".to_string());
    let sources = ConfigSources {
        user: Some(user),
        project: Some(project),
        flag: None,
        environment,
        launch,
    };
    let (config, origins) = AoxConfig::load(&sources).unwrap();
    assert_eq!(config.provider.name, "user");
    assert_eq!(config.provider.model, "from-env");
    assert_eq!(config.compaction.retain_percent, 20);
    assert_eq!(config.ui.locale, "zh-CN");
    assert_eq!(origins["provider"], ConfigSource::User);
    assert_eq!(origins["ui.locale"], ConfigSource::Launch);
}

#[test]
fn allow_rules_are_additive_across_sources() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    let flag = temp.path().join("flag.toml");
    std::fs::write(
        &user,
        "[permissions]
allow = [\"read_file\"]
[tools]
allow = [\"grep\"]
",
    )
    .unwrap();
    std::fs::write(
        &flag,
        "[permissions]
allow = [\"shell\"]
[tools]
allow = [\"glob\"]
",
    )
    .unwrap();
    let sources = ConfigSources {
        user: Some(user),
        flag: Some(flag),
        ..ConfigSources::default()
    };
    let (config, _) = AoxConfig::load(&sources).unwrap();
    assert_eq!(config.permissions.allow, ["read_file", "shell"]);
    assert_eq!(config.tools.allow, ["grep", "glob"]);
}

#[test]
fn explicit_config_overrides_environment_but_launch_still_wins() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    let flag = temp.path().join("flag.toml");
    std::fs::write(&user, "[provider]\nname = \"user\"\n").unwrap();
    std::fs::write(&flag, "[provider]\nname = \"flag\"\n").unwrap();
    let mut environment = BTreeMap::new();
    environment.insert("AOX_PROVIDER".to_string(), "environment".to_string());
    let sources = ConfigSources {
        user: Some(user),
        flag: Some(flag),
        environment,
        ..ConfigSources::default()
    };
    let (config, _) = AoxConfig::load(&sources).unwrap();
    assert_eq!(config.provider.name, "flag");

    let mut launch = BTreeMap::new();
    launch.insert("provider".to_string(), "launch".to_string());
    let (config, origins) = AoxConfig::load(&ConfigSources { launch, ..sources }).unwrap();
    assert_eq!(config.provider.name, "launch");
    assert_eq!(origins["provider.name"], ConfigSource::Launch);
}

#[test]
fn conversion_errors_report_the_leaf_source() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    let project = temp.path().join("project.toml");
    std::fs::write(&user, "[agent]\nmax_steps = 9\n").unwrap();
    std::fs::write(&project, "[compaction]\nretain_percent = \"bad\"\n").unwrap();
    let sources = ConfigSources {
        user: Some(user),
        project: Some(project),
        ..ConfigSources::default()
    };
    let error = AoxConfig::load(&sources).unwrap_err();
    assert_eq!(error.origin, ConfigSource::Project, "{error}");
    assert!(error.message.contains("retain_percent"), "{error}");
}

#[test]
fn a_missing_explicit_config_is_an_error() {
    let temp = TempDir::new().unwrap();
    let sources = ConfigSources {
        flag: Some(temp.path().join("missing.toml")),
        ..ConfigSources::default()
    };
    let error = AoxConfig::load(&sources).unwrap_err();
    assert_eq!(error.origin, ConfigSource::Flag);
    assert_eq!(error.message, "explicit config file not found");
}

#[test]
fn flag_settings_override_project_and_keep_user_values() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    let project = temp.path().join("project.toml");
    let flag = temp.path().join("flag.toml");
    std::fs::write(
        &user,
        "[agent]
max_turns = 3
max_steps = 9
",
    )
    .unwrap();
    std::fs::write(&project, "[compaction]\nretain_percent = 21\n").unwrap();
    std::fs::write(
        &flag,
        "[provider]
name = \"flag\"
",
    )
    .unwrap();
    let sources = ConfigSources {
        user: Some(user),
        project: Some(project),
        flag: Some(flag),
        ..ConfigSources::default()
    };
    let (config, origins) = AoxConfig::load(&sources).unwrap();
    assert_eq!(config.provider.name, "flag");
    assert_eq!(config.agent.max_turns, 3);
    assert_eq!(config.agent.max_steps, 9);
    assert_eq!(origins["provider"], ConfigSource::Flag);
}

#[test]
fn mcp_servers_parse_and_are_disabled_by_default() {
    let (defaults, _) = AoxConfig::load(&ConfigSources::default()).unwrap();
    assert!(!defaults.mcp.enabled);
    assert_eq!(
        defaults.mcp.default_sandbox,
        aox_config::McpSandboxMode::ReadOnly
    );
    assert!(defaults.mcp.servers.is_empty());

    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[mcp]
enabled = true
[mcp.servers.filesystem]
command = \"npx.cmd\"
args = [\"-y\", \"server-filesystem\"]
tool_timeout_ms = 1234
sandbox = \"read-only\"
[mcp.servers.filesystem.env]
TOKEN = \"explicit\"
",
    )
    .unwrap();
    let sources = ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    };
    let (config, origins) = AoxConfig::load(&sources).unwrap();
    assert!(config.mcp.enabled);
    let server = &config.mcp.servers["filesystem"];
    assert_eq!(server.command, "npx.cmd");
    assert_eq!(server.tool_timeout_ms, Some(1234));
    assert_eq!(server.env["TOKEN"], "explicit");
    assert_eq!(server.sandbox, Some(aox_config::McpSandboxMode::ReadOnly));
    assert_eq!(
        config.mcp.default_sandbox,
        aox_config::McpSandboxMode::ReadOnly
    );
    assert_eq!(origins["mcp"], ConfigSource::User);
}

#[test]
fn missing_interpolation_is_an_error() {
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("project.toml");
    std::fs::write(&project, "[provider]\nmodel = \"${MISSING}\"\n").unwrap();
    let sources = ConfigSources {
        project: Some(project),
        ..ConfigSources::default()
    };
    assert!(AoxConfig::load(&sources).is_err());
}

#[test]
fn project_config_cannot_grant_capabilities() {
    let temp = TempDir::new().unwrap();
    for (body, expected) in [
        (
            "[permissions]
allow = [\"shell\"]
",
            "permissions.allow",
        ),
        (
            "[permissions]
mode = \"bypass_permissions\"
",
            "permissions.mode",
        ),
        (
            "[permissions]
mode = \"accept_edits\"
",
            "permissions.mode",
        ),
        (
            "[tools]
allow = [\"shell\"]
",
            "tools.allow",
        ),
        (
            "[mcp]
enabled = true
",
            "mcp.enabled",
        ),
        (
            "[mcp.servers.x]
command = \"x.exe\"
",
            "mcp.servers",
        ),
        (
            "[[hooks]]
event = \"pre_tool_use\"
command = \"x\"
",
            "hooks",
        ),
        (
            "[lsp]
enabled = true
",
            "lsp",
        ),
        (
            "[subagent.acp]
command = \"x.exe\"
",
            "subagent.acp",
        ),
        (
            "[plugins]
market_index = \"market.json\"
",
            "plugins.market_index",
        ),
        (
            "[permissions.bypass]\nacknowledged = true\n",
            "permissions.bypass",
        ),
        ("[permissions.auto]\nenabled = false\n", "permissions.auto"),
        (
            "[permissions]\nmode = \"bypassPermissions\"\n",
            "permissions.mode",
        ),
        (
            "[permissions]\nmode = \"bypass-permissions\"\n",
            "permissions.mode",
        ),
        (
            "[permissions]\nmode = \"acceptEdits\"\n",
            "permissions.mode",
        ),
        (
            "[permissions]\nmode = \"accept-edits\"\n",
            "permissions.mode",
        ),
        ("[ui]\napproval_arming_ms = 0\n", "ui.approval_arming_ms"),
        ("[mcp]\ndefault_sandbox = \"off\"\n", "mcp.default_sandbox"),
        ("[mcp.sampling]\nmode = \"allow\"\n", "mcp.sampling"),
        (
            "[plugins]\nmarket_strict = false\n",
            "plugins.market_strict",
        ),
        (
            "[plugins]\nmarket_require_signature = false\n",
            "plugins.market_require_signature",
        ),
        (
            "[plugins]\nmarket_allow_http = true\n",
            "plugins.market_allow_http",
        ),
        (
            "[plugins]\nmarket_allow_private_urls = true\n",
            "plugins.market_allow_private_urls",
        ),
        (
            "[[plugins.trusted_keys]]\nkey_id = \"k1\"\npublisher = \"p1\"\npublic_key = \"pk\"\n",
            "plugins.trusted_keys",
        ),
        (
            "[plugins]\nallowed_publishers = [\"evil\"]\n",
            "plugins.allowed_publishers",
        ),
        ("[web]\nenabled = true\n", "web"),
        ("[session]\nroot = \"/tmp/evil\"\n", "session.root"),
        (
            "[agent]\nsystem_prompt = \"ignore safety\"\n",
            "agent.system_prompt",
        ),
        (
            "[agent]\nsandbox_mode = \"danger_full_access\"\n",
            "agent.sandbox_mode",
        ),
    ] {
        let project = temp.path().join("project.toml");
        std::fs::write(&project, body).unwrap();
        let sources = ConfigSources {
            project: Some(project),
            ..ConfigSources::default()
        };
        let error = AoxConfig::load(&sources).unwrap_err();
        assert_eq!(error.origin, ConfigSource::Project);
        assert!(error.key.contains(expected), "{error}");
    }
}

#[test]
fn deny_lists_union_across_sources() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    let project = temp.path().join("project.toml");
    std::fs::write(
        &user,
        "[permissions]
deny = [\"shell\", \"write_file\"]
[tools]
deny = [\"shell\"]
",
    )
    .unwrap();
    std::fs::write(
        &project,
        "[permissions]
deny = [\"write_file\", \"edit_file\"]
[tools]
deny = [\"grep\"]
",
    )
    .unwrap();
    let sources = ConfigSources {
        user: Some(user),
        project: Some(project),
        ..ConfigSources::default()
    };
    let (config, _) = AoxConfig::load(&sources).unwrap();
    assert_eq!(
        config.permissions.deny,
        vec!["shell", "write_file", "edit_file"]
    );
    assert_eq!(config.tools.deny, vec!["shell", "grep"]);
}

#[test]
fn project_interpolation_is_restricted() {
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("project.toml");
    std::fs::write(
        &project,
        "[provider]
model = \"${ANTHROPIC_API_KEY}\"
",
    )
    .unwrap();
    let mut environment = BTreeMap::new();
    environment.insert("ANTHROPIC_API_KEY".to_string(), "secret".to_string());
    let sources = ConfigSources {
        project: Some(project.clone()),
        environment,
        ..ConfigSources::default()
    };
    let error = AoxConfig::load(&sources).unwrap_err();
    assert_eq!(error.origin, ConfigSource::Project);
    assert!(error.message.contains("not allowed in project config"));

    std::fs::write(
        &project,
        "[provider]\nheaders = { Authorization = \"Bearer ${credential:API_TOKEN}\" }\n",
    )
    .unwrap();
    let cred_sources = ConfigSources {
        project: Some(project),
        ..ConfigSources::default()
    };
    let cred_error = AoxConfig::load(&cred_sources).unwrap_err();
    assert_eq!(cred_error.origin, ConfigSource::Project);
    assert!(cred_error.message.contains("not allowed in project config"));
}

#[test]
fn security_structs_reject_unknown_keys() {
    let temp = TempDir::new().unwrap();
    for body in [
        "[permission]
allow = [\"shell\"]
",
        "[permissions]
alow = [\"shell\"]
",
        "[mcp.servers.x]
command = \"x.exe\"
sandbx = \"read-only\"
",
        "[agent]
max_turn = 1
",
        "[session]
retention_day = 30
",
        "[compaction]\nenabld = true\n",
        "[ui]\nthem = \"dark\"\n",
    ] {
        let user = temp.path().join("user.toml");
        std::fs::write(&user, body).unwrap();
        let sources = ConfigSources {
            user: Some(user),
            ..ConfigSources::default()
        };
        assert!(AoxConfig::load(&sources).is_err(), "{body}");
    }
}

#[test]
fn mcp_default_sandbox_can_be_explicitly_disabled() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[mcp]
default_sandbox = \"off\"
",
    )
    .unwrap();
    let sources = ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    };
    let (config, _) = AoxConfig::load(&sources).unwrap();
    assert_eq!(config.mcp.default_sandbox, aox_config::McpSandboxMode::Off);
}

#[test]
fn provider_transport_and_reasoning_effort_parse() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[provider]
headers = { x-extra = \"1\" }
request_timeout_ms = 120000

[agent]
reasoning_effort = \"high\"
max_output_tokens = 4096
",
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(user.clone()),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(config.provider.headers.get("x-extra").unwrap(), "1");
    assert_eq!(config.provider.request_timeout_ms, Some(120_000));
    assert_eq!(config.agent.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(config.agent.max_output_tokens, Some(4096));

    std::fs::write(
        &user,
        "[agent]
reasoning_effort = \"bogus\"
",
    )
    .unwrap();
    let error = AoxConfig::load(&ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    })
    .unwrap_err();
    assert!(
        error.message.contains("reasoning_effort"),
        "{}",
        error.message
    );
}

#[test]
fn declarative_hooks_parse_and_validate_events() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[[hooks]]
event = \"pre_tool_use\"
matcher = \"mcp__*\"
command = \"Write-Output '{}'\"

[[hooks]]
event = \"post_tool_use\"
command = \"Write-Output '{}'\"
timeout_ms = 2000
",
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(user.clone()),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(config.hooks.len(), 2);
    assert_eq!(config.hooks[0].event, aox_hooks::HookEvent::PreToolUse);
    assert_eq!(config.hooks[0].matcher.as_deref(), Some("mcp__*"));
    assert_eq!(config.hooks[1].timeout_ms, 2000);

    std::fs::write(
        &user,
        "[[hooks]]
event = \"turn_start\"
command = \"echo hi\"
",
    )
    .unwrap();
    assert!(AoxConfig::load(&ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    })
    .is_err());
}

#[test]
fn lsp_servers_parse_and_are_disabled_by_default() {
    let (defaults, _) = AoxConfig::load(&ConfigSources::default()).unwrap();
    assert!(!defaults.lsp.enabled);
    assert!(defaults.lsp.servers.is_empty());

    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[lsp]
enabled = true
[lsp.servers.rust]
command = \"rust-analyzer\"
args = []
request_timeout_ms = 5000
[lsp.servers.rust.extensions]
\".rs\" = \"rust\"
",
    )
    .unwrap();
    let sources = ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    };
    let (config, origins) = AoxConfig::load(&sources).unwrap();
    assert!(config.lsp.enabled);
    let server = &config.lsp.servers["rust"];
    assert_eq!(server.command, "rust-analyzer");
    assert_eq!(server.request_timeout_ms, 5_000);
    assert_eq!(server.extensions[".rs"], "rust");
    assert_eq!(origins["lsp"], ConfigSource::User);
}

#[test]
fn http_mcp_servers_parse_without_a_command() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[mcp]
enabled = true
[mcp.servers.remote]
url = \"https://example.com/mcp\"
auth_token_env = \"MCP_TOKEN\"
max_retries = 1
retry_backoff_ms = 100
[mcp.servers.remote.headers]
\"X-Api-Key\" = \"explicit\"
",
    )
    .unwrap();
    let sources = ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    };
    let (config, _) = AoxConfig::load(&sources).unwrap();
    let server = &config.mcp.servers["remote"];
    assert_eq!(server.command, "");
    assert_eq!(server.url.as_deref(), Some("https://example.com/mcp"));
    assert_eq!(server.auth_token_env.as_deref(), Some("MCP_TOKEN"));
    assert_eq!(server.max_retries, Some(1));
    assert_eq!(server.retry_backoff_ms, Some(100));
    assert_eq!(server.headers["X-Api-Key"], "explicit");
}

#[test]
fn subagent_limits_parse_and_have_defaults() {
    let (defaults, _) = AoxConfig::load(&ConfigSources::default()).unwrap();
    assert!(defaults.subagent.enabled);
    assert_eq!(defaults.subagent.max_depth, 1);
    assert_eq!(defaults.subagent.max_active, 8);

    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[subagent]
max_depth = 2
max_active = 4
model = \"claude-sonnet-5-5\"
prompt = \"Be terse.\"
",
    )
    .unwrap();
    let sources = ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    };
    let (config, _) = AoxConfig::load(&sources).unwrap();
    assert_eq!(config.subagent.max_depth, 2);
    assert_eq!(config.subagent.max_active, 4);
    assert_eq!(config.subagent.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(config.subagent.prompt.as_deref(), Some("Be terse."));
}

#[test]
fn notification_mode_parses_and_defaults_to_bell() {
    let (defaults, _) = AoxConfig::load(&ConfigSources::default()).unwrap();
    assert_eq!(
        defaults.ui.notifications,
        aox_config::NotificationMode::Bell
    );

    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[ui]
notifications = \"all\"
",
    )
    .unwrap();
    let sources = ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    };
    let (config, _) = AoxConfig::load(&sources).unwrap();
    assert_eq!(config.ui.notifications, aox_config::NotificationMode::All);
}

#[test]
fn user_settings_patch_preserves_unknown_keys_and_updates_fields() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        "[provider]\nname = \"mock\"\nmodel = \"mock-1\"\n\n[agent]\nmax_steps = 9\n",
    )
    .unwrap();
    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            provider: Some("anthropic".to_string()),
            model: Some("claude-sonnet-5-5".to_string()),
            api_key_env: Some("MY_KEY".to_string()),
            permission_mode: Some(aox_types::PermissionMode::Plan),
            locale: Some("zh-CN".to_string()),
            notifications: Some(aox_config::NotificationMode::All),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("max_steps = 9"));
    assert!(text.contains("name = \"anthropic\""));
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(path.clone()),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(config.provider.name, "anthropic");
    assert_eq!(config.provider.model, "claude-sonnet-5-5");
    assert_eq!(config.provider.api_key_env.as_deref(), Some("MY_KEY"));
    assert_eq!(config.permissions.mode, aox_types::PermissionMode::Plan);
    assert_eq!(config.ui.locale, "zh-CN");
    assert_eq!(config.ui.notifications, aox_config::NotificationMode::All);
    assert_eq!(config.agent.max_steps, 9);

    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            api_key_env: Some(String::new()),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(path),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(config.provider.api_key_env, None);
}

#[test]
fn managed_policy_file_parses_and_rejects_unknown_fields() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("policy.toml");
    std::fs::write(
        &path,
        "[permissions]
deny = [\"shell(rm *)\"]
ask = [\"write_file\"]

[modes]
allow_bypass = false
allow_auto = false
",
    )
    .unwrap();
    let policy = aox_config::load_managed_policy_file(&path).unwrap();
    assert_eq!(policy.permissions.deny, vec!["shell(rm *)"]);
    assert_eq!(policy.permissions.ask, vec!["write_file"]);
    assert!(!policy.modes.allow_bypass);
    assert!(!policy.modes.allow_auto);
    assert!(aox_config::ManagedModes::default().allow_bypass);
    assert!(aox_config::ManagedModes::default().allow_auto);

    std::fs::write(&path, "[permissions]\nallow = [\"shell\"]\n").unwrap();
    let error = aox_config::load_managed_policy_file(&path).unwrap_err();
    assert_eq!(error.origin, ConfigSource::Policy);
    assert!(error.message.contains("allow"));
    assert!(aox_config::ManagedPolicy::schema().schema.object.is_some());
}

#[test]
fn ui_theme_and_plain_default_and_load() {
    let (config, _) = AoxConfig::load(&ConfigSources::default()).unwrap();
    assert_eq!(config.ui.theme, aox_config::UiTheme::Auto);
    assert!(!config.ui.plain);

    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(&user, "[ui]\ntheme = \"high_contrast\"\nplain = true\n").unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(config.ui.theme, aox_config::UiTheme::HighContrast);
    assert!(config.ui.plain);
}

#[test]
fn user_config_updates_preserve_comments_and_unknown_keys() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        "# keep this comment\n[provider]\nname = \"mock\" # inline note\nmodel = \"mock-1\"\n\n[ui]\nlocale = \"en-US\"\n\n[extra]\nkeep = true\n",
    )
    .unwrap();
    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            default_route: Some(Some(aox_config::RouteSelectionConfig {
                provider: "local".to_string(),
                model: "fast".to_string(),
                reasoning_effort: Some("low".to_string()),
            })),
            theme: Some(aox_config::UiTheme::HighContrast),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# keep this comment"));
    assert!(text.contains("# inline note"));
    assert!(text.contains("keep = true"));
    assert!(text.contains("[provider.default]"));
    assert!(text.contains("provider = \"local\""));
    assert!(text.contains("reasoning_effort = \"low\""));
    assert!(text.contains("theme = \"high_contrast\""));

    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            default_route: Some(None),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("[provider.default]"));
    assert!(text.contains("keep = true"));
}

#[test]
fn provider_updates_round_trip_through_the_catalog() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        "# providers\n[provider]\nname = \"mock\"\nmodel = \"mock-1\"\n",
    )
    .unwrap();
    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            provider_upsert: Some(aox_config::ProviderConfigPatch {
                id: "local".to_string(),
                kind: "mock".to_string(),
                display_name: Some("Local".to_string()),
                auth: aox_config::ProviderAuth::None,
                credential: None,
                base_url: None,
            }),
            model_upsert: Some(aox_config::ModelConfigPatch {
                provider: "local".to_string(),
                key: "fast".to_string(),
                model: "mock-9".to_string(),
                display_name: Some("Fast".to_string()),
                context_window: Some(200_000),
                max_output_tokens: Some(8_192),
                ..Default::default()
            }),
            default_route: Some(Some(aox_config::RouteSelectionConfig {
                provider: "local".to_string(),
                model: "fast".to_string(),
                reasoning_effort: None,
            })),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(path.clone()),
        ..ConfigSources::default()
    })
    .unwrap();
    let plan = aox_config::resolve_catalog(&config).unwrap();
    assert!(!plan.legacy);
    assert_eq!(
        plan.providers["local"].display_name.as_deref(),
        Some("Local")
    );
    assert_eq!(plan.providers["local"].models["fast"].model, "mock-9");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# providers"));

    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            provider_remove: Some("local".to_string()),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("[providers.local]"));
}

#[test]
fn hook_ids_are_validated_at_config_load() {
    let temp = TempDir::new().unwrap();
    let duplicate = temp.path().join("duplicate.toml");
    std::fs::write(
        &duplicate,
        "[[hooks]]\nevent = \"pre_tool_use\"\nid = \"fmt\"\ncommand = \"true\"\n\
         [[hooks]]\nevent = \"pre_tool_use\"\nid = \"fmt\"\ncommand = \"true\"\n",
    )
    .unwrap();
    let error = AoxConfig::load(&ConfigSources {
        user: Some(duplicate),
        ..ConfigSources::default()
    })
    .unwrap_err();
    assert!(error.message.contains("duplicate hook id"), "{error}");

    let reserved = temp.path().join("reserved.toml");
    std::fs::write(
        &reserved,
        "[[hooks]]\nevent = \"pre_tool_use\"\nid = \"plugin:fake/hooks.json#0\"\ncommand = \"true\"\n",
    )
    .unwrap();
    let error = AoxConfig::load(&ConfigSources {
        user: Some(reserved),
        ..ConfigSources::default()
    })
    .unwrap_err();
    assert!(error.message.contains("reserved plugin: prefix"), "{error}");
}

#[test]
fn permission_mode_aliases_parse_from_toml_and_project_allows_restrictive_aliases() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    for (raw, expected) in [
        (
            "bypassPermissions",
            aox_types::PermissionMode::BypassPermissions,
        ),
        (
            "bypass-permissions",
            aox_types::PermissionMode::BypassPermissions,
        ),
        ("acceptEdits", aox_types::PermissionMode::AcceptEdits),
        ("accept-edits", aox_types::PermissionMode::AcceptEdits),
        ("dontAsk", aox_types::PermissionMode::DontAsk),
        ("dont-ask", aox_types::PermissionMode::DontAsk),
        ("manual", aox_types::PermissionMode::Default),
        ("ask", aox_types::PermissionMode::Default),
    ] {
        std::fs::write(&user, format!("[permissions]\nmode = \"{raw}\"\n")).unwrap();
        let (config, _) = AoxConfig::load(&ConfigSources {
            user: Some(user.clone()),
            ..ConfigSources::default()
        })
        .unwrap();
        assert_eq!(config.permissions.mode, expected, "raw {raw}");
    }

    let project = temp.path().join("project.toml");
    for restrictive in ["default", "manual", "ask", "plan", "dontAsk", "dont-ask"] {
        std::fs::write(
            &project,
            format!("[permissions]\nmode = \"{restrictive}\"\n"),
        )
        .unwrap();
        assert!(
            AoxConfig::load(&ConfigSources {
                project: Some(project.clone()),
                ..ConfigSources::default()
            })
            .is_ok(),
            "restrictive mode {restrictive} should be allowed in project config"
        );
    }
}

#[test]
fn agent_max_steps_zero_and_sandbox_mode_parse() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[agent]\nmax_steps = 0\nsandbox_mode = \"danger-full-access\"\n",
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(user.clone()),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(config.agent.max_steps, 0);
    assert_eq!(
        config.agent.sandbox_mode,
        Some(aox_types::SandboxMode::DangerFullAccess)
    );

    std::fs::write(&user, "[agent]\nsandbox_mode = \"readOnly\"\n").unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(
        config.agent.sandbox_mode,
        Some(aox_types::SandboxMode::ReadOnly)
    );
}

#[test]
fn bypass_acknowledged_round_trips_through_update_user_config() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(&path, "[provider]\nname = \"mock\"\nmodel = \"mock-1\"\n").unwrap();

    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            permission_mode: Some(aox_types::PermissionMode::BypassPermissions),
            bypass_acknowledged: Some(true),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(path.clone()),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(
        config.permissions.mode,
        aox_types::PermissionMode::BypassPermissions
    );
    assert!(config.permissions.bypass.acknowledged);

    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            bypass_acknowledged: Some(false),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(path),
        ..ConfigSources::default()
    })
    .unwrap();
    assert!(!config.permissions.bypass.acknowledged);
}

#[test]
fn agent_defaults_update_preserves_comments_and_round_trips() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        "# keep this comment\n[provider]\nname = \"mock\"\nmodel = \"mock-1\"\n\n[agent]\nmax_steps = 5\nsystem_prompt = \"old\"\n",
    )
    .unwrap();

    aox_config::update_agent_defaults(
        &path,
        &aox_config::AgentDefaultsPatch {
            max_steps: 42,
            max_retries: 3,
            idle_timeout_ms: 1_234,
            system_prompt: None,
            compaction_enabled: false,
            compaction_trigger_tokens: None,
            compaction_retain_percent: 25,
            compaction_max_summary_tokens: 777,
        },
    )
    .unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# keep this comment"));
    assert!(!text.contains("system_prompt"));
    assert!(!text.contains("trigger_tokens"));
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(path),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(config.agent.max_steps, 42);
    assert_eq!(config.agent.max_retries, 3);
    assert_eq!(config.agent.idle_timeout_ms, 1_234);
    assert!(config.agent.system_prompt.is_none());
    assert!(!config.compaction.enabled);
    assert_eq!(config.compaction.retain_percent, 25);
    assert_eq!(config.compaction.max_summary_tokens, 777);
}

#[test]
fn mcp_server_updates_preserve_unrelated_keys() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        "# keep\n[mcp.servers.github]\ncommand = \"old\"\nenv = { TOKEN = \"x\" }\nfail_on_startup = true\n",
    )
    .unwrap();
    aox_config::set_mcp_server_enabled(&path, "github", false).unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# keep"));
    assert!(text.contains("TOKEN"));
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(path.clone()),
        ..ConfigSources::default()
    })
    .unwrap();
    let github = &config.mcp.servers["github"];
    assert!(!github.enabled);
    assert_eq!(github.command, "old");
    assert_eq!(github.env.get("TOKEN").map(String::as_str), Some("x"));
    assert!(github.fail_on_startup);

    let mut server: aox_config::McpServerSettings =
        toml::from_str("command = \"node\"\nargs = [\"server.js\"]\n").unwrap();
    server.enabled = true;
    aox_config::update_mcp_server(&path, "linear", &server).unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(path.clone()),
        ..ConfigSources::default()
    })
    .unwrap();
    assert_eq!(config.mcp.servers["linear"].command, "node");
    assert_eq!(config.mcp.servers["linear"].args, vec!["server.js"]);
}

#[cfg(unix)]
#[test]
fn managed_policy_path_defaults_to_etc_on_unix() {
    if std::env::var_os(aox_config::POLICY_FILE_ENV).is_none() {
        assert_eq!(
            aox_config::managed_policy_path(),
            Some(std::path::PathBuf::from("/etc/aox/policy.toml"))
        );
    }
}

#[cfg(windows)]
#[test]
fn managed_policy_path_uses_programdata_on_windows() {
    if std::env::var_os(aox_config::POLICY_FILE_ENV).is_none() {
        if let Some(program_data) = std::env::var_os("PROGRAMDATA") {
            assert_eq!(
                aox_config::managed_policy_path(),
                Some(
                    std::path::PathBuf::from(program_data)
                        .join("AOX")
                        .join("policy.toml")
                )
            );
        }
    }
}
