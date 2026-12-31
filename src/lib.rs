use zed_extension_api as zed;

struct BloodTools;

impl zed::Extension for BloodTools {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        id: &zed::LanguageServerId,
        worktree: &zed::Worktree,
    ) -> zed::Result<zed::Command> {
        let (binary, fallback, args) = match id.as_ref() {
            "blood-lsp" => (
                "blood",
                ".blood/bin/blood",
                vec!["lsp".into(), "--stdio".into()],
            ),
            "blood-completion" => ("blood-completion", ".local/bin/blood-completion", vec![]),
            other => return Err(format!("Unknown Blood server: {other}")),
        };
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
}

zed::register_extension!(BloodTools);
