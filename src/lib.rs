use serde_json::Value;
use std::collections::BTreeMap;
use zed_extension_api as zed;

struct BloodTools;

fn path_command(
    binary: &str,
    fallback: &str,
    args: Vec<String>,
    worktree: &zed::Worktree,
) -> zed::Result<zed::Command> {
    let env = worktree.shell_env();
    let command = worktree
        .which(binary)
        .or_else(|| {
            let (_, home) = env.iter().find(|(key, _)| key == "HOME")?;
            Some(format!("{home}/{fallback}"))
        })
        .ok_or_else(|| format!("Install {binary} on PATH"))?;
    Ok(zed::Command { command, args, env })
}

fn debug_config(config: &str) -> Result<Value, String> {
    serde_json::from_str(config).map_err(|e| format!("Invalid Blood debug config: {e}"))
}

impl zed::Extension for BloodTools {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        id: &zed::LanguageServerId,
        worktree: &zed::Worktree,
    ) -> zed::Result<zed::Command> {
        match id.as_ref() {
            "blood-lsp" => path_command(
                "blood",
                ".blood/bin/blood",
                vec!["lsp".into(), "--stdio".into()],
                worktree,
            ),
            "blood-completion" => path_command(
                "blood-completion",
                ".local/bin/blood-completion",
                vec![],
                worktree,
            ),
            other => Err(format!("Unknown Blood server: {other}")),
        }
    }

    fn get_dap_binary(
        &mut self,
        adapter_name: String,
        config: zed::DebugTaskDefinition,
        user_provided_debug_adapter_path: Option<String>,
        worktree: &zed::Worktree,
    ) -> zed::Result<zed::DebugAdapterBinary, String> {
        if adapter_name != "blood-lldb" {
            return Err(format!("Unknown Blood debug adapter: {adapter_name}"));
        }
        let parsed = debug_config(&config.config)?;
        let request = parsed
            .get("request")
            .and_then(Value::as_str)
            .unwrap_or("launch");
        let attach = request == "attach";
        let adapter = user_provided_debug_adapter_path
            .or_else(|| worktree.which("lldb-dap"))
            .or_else(|| worktree.which("lldb-vscode"))
            .ok_or("Install lldb-dap (part of LLVM) and make sure it is on PATH; alternatively set `dap.blood-lldb.binary`.")?;
        let cwd = parsed
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| Some(worktree.root_path()));
        Ok(zed::DebugAdapterBinary {
            command: Some(adapter),
            arguments: vec![],
            envs: worktree.shell_env(),
            cwd,
            connection: None,
            request_args: zed::StartDebuggingRequestArguments {
                configuration: config.config,
                request: if attach {
                    zed::StartDebuggingRequestArgumentsRequest::Attach
                } else {
                    zed::StartDebuggingRequestArgumentsRequest::Launch
                },
            },
        })
    }

    fn dap_request_kind(
        &mut self,
        adapter_name: String,
        config: Value,
    ) -> zed::Result<zed::StartDebuggingRequestArgumentsRequest, String> {
        if adapter_name != "blood-lldb" {
            return Err(format!("Unknown Blood debug adapter: {adapter_name}"));
        }
        match config.get("request").and_then(Value::as_str) {
            Some("launch") | None => Ok(zed::StartDebuggingRequestArgumentsRequest::Launch),
            Some("attach") => Ok(zed::StartDebuggingRequestArgumentsRequest::Attach),
            Some(other) => Err(format!("Unsupported Blood debug request: {other}")),
        }
    }

    fn dap_config_to_scenario(
        &mut self,
        config: zed::DebugConfig,
    ) -> zed::Result<zed::DebugScenario, String> {
        if config.adapter != "blood-lldb" {
            return Err(format!("Unknown Blood debug adapter: {}", config.adapter));
        }
        let mut value = serde_json::Map::new();
        match config.request {
            zed::DebugRequest::Launch(launch) => {
                value.insert("request".into(), "launch".into());
                value.insert("program".into(), launch.program.into());
                value.insert("args".into(), launch.args.into());
                let env: BTreeMap<_, _> = launch.envs.into_iter().collect();
                value.insert(
                    "env".into(),
                    serde_json::to_value(env).map_err(|e| e.to_string())?,
                );
                if let Some(cwd) = launch.cwd {
                    value.insert("cwd".into(), cwd.into());
                }
            }
            zed::DebugRequest::Attach(attach) => {
                value.insert("request".into(), "attach".into());
                if let Some(process_id) = attach.process_id {
                    value.insert("processId".into(), process_id.into());
                }
            }
        }
        if let Some(stop) = config.stop_on_entry {
            value.insert("stopOnEntry".into(), stop.into());
        }
        let serialized = serde_json::to_string(&value).map_err(|e| e.to_string())?;
        Ok(zed::DebugScenario {
            label: config.label,
            adapter: config.adapter,
            build: None,
            config: serialized,
            tcp_connection: None,
        })
    }
}

zed::register_extension!(BloodTools);
