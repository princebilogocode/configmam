//! Ouvre un outil de code branché sur CStudio. Les réglages passent par sa session ou par un fichier à nous :
//! la configuration habituelle de l'outil n'est jamais modifiée.

use super::*;

pub struct Agent {
    pub name: &'static str,
    pub what: &'static str,
    bin: &'static str,
    /// Commande officielle d'installation.
    pub get: &'static str,
}
pub static AGENTS: &[Agent] = &[
    Agent { name: "Claude Code", what: "L'agent d'Anthropic, dans le terminal", bin: "claude", get: if cfg!(windows) { "irm https://claude.ai/install.ps1 | iex" } else { "curl -fsSL https://claude.ai/install.sh | bash" } },
    Agent { name: "opencode", what: "Agent libre, dans le terminal", bin: "opencode", get: "npm install -g opencode-ai" },
    Agent { name: "Codex", what: "L'agent d'OpenAI, dans le terminal", bin: "codex", get: "npm install -g @openai/codex" },
    Agent { name: "DeepSeek Harness", what: "L'agent de DeepSeek, dans le navigateur", bin: "dsh", get: "npm install -g @deepseek-ai/dsh@0.3.0-rc.4" },
];

impl Agent {
    #[cfg(windows)]
    pub fn find(&self) -> Option<PathBuf> {
        let extra = [("USERPROFILE", r".local\bin"), ("APPDATA", "npm")].into_iter().filter_map(|(v, d)| Some(PathBuf::from(std::env::var_os(v)?).join(d)));
        let path = std::env::var_os("PATH").unwrap_or_default();
        // L'application de bureau DeepSeek Harness contient sa commande `dsh`, sans l'ajouter au PATH.
        let app = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(r"Programs\DeepSeek Harness\resources\runtime\cli\bin"));
        std::env::split_paths(&path).chain(extra).chain(app).flat_map(|d| ["exe", "cmd"].map(|e| d.join(format!("{}.{e}", self.bin)))).find(|p| p.is_file())
    }

    #[cfg(target_os = "macos")]
    pub fn find(&self) -> Option<PathBuf> {
        let home = crate::win::home();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let app = PathBuf::from("/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin");
        // `claude` s'installe dans ~/.local/bin, npm dans le préfixe Homebrew.
        let extra = [home.join(".local/bin"), PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")];
        std::env::split_paths(&path).chain(extra).chain([app]).map(|d| d.join(self.bin)).find(|p| p.is_file())
    }
}

/// Une valeur placée dans un fichier .cmd : seuls des caractères sans effet passent.
fn safe(s: &str) -> Result<&str, String> {
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:@+".contains(c)) { Err("Nom de modèle invalide.".into()) } else { Ok(s) }
}
/// Un chemin pour une variable d'environnement : `%` doublé dans un fichier .cmd.
fn env_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) { s.replace('%', "%%") } else { s.into_owned() }
}

/// Un chemin entre guillemets dans un fichier .cmd. Windows interdit déjà les guillemets dans les noms.
#[cfg(windows)]
fn quoted(p: &Path) -> Result<String, String> {
    let s = p.to_string_lossy();
    if s.contains(['"', '\r', '\n']) { Err("Dossier invalide.".into()) } else { Ok(format!("\"{}\"", s.replace('%', "%%"))) }
}

/// Ce qu'un petit modèle doit savoir pour bien se servir de ses outils. Sans cela, il répond qu'il ne peut pas lire les
/// fichiers. En anglais, la langue des autres consignes, et sans aucun signe particulier : le texte passe par un .cmd.
const GUIDE: &str = "You are a coding assistant working on the computer of the user. The files of the user are in the current directory: use the tools to look at them before you answer. Never say that you cannot access them and never guess their content. For a greeting or a general question, just reply without any tool. Always write your answers in French, unless the user writes in another language.";

/// `how` : la façon de créer un fichier avec les outils de ce programme. Sans elle, le modèle recopie le code dans sa
/// réponse et laisse la personne l'enregistrer.
fn guide(how: &str) -> String {
    let file = format!(" When the user asks for a program, a page or a file, never write the code in your answer: {how}. Then say in one sentence what the file does. For a greeting");
    GUIDE.replacen(" For a greeting", &file, 1)
}
/// Le mode allégé de Claude Code n'a pas d'outil « Write », même demandé : « Edit » crée aussi des fichiers.
const WITH_EDIT: &str = "call the Edit tool to create the file in the current directory, with an empty old_string and the whole content in new_string";

const WITH_TOOLS: &str = "create the file in the current directory with your tools";

/// Le réglage de DeepSeek Harness : son profil habituel ajoute 31 outils et la liste de toutes les compétences du PC,
/// soit 12 000 tokens avant la question. Celui-ci garde les fichiers, la recherche et le terminal.
const PRESET: &str = "- insert:
    - id: preset-cstudio
      name: '@deepseek-ai/dsh-agent-preset'
      config:
        id: cstudio
        order: 0
        plugins:
          - id: persona
            name: '@deepseek-ai/dsh-persona'
            config:
              prefix: '{GUIDE}'
              complete: true
          - id: tool-bash
            name: '@deepseek-ai/dsh-tool-bash'
            disabled: !!js process.platform === 'win32'
          - id: tool-pwsh
            name: '@deepseek-ai/dsh-tool-pwsh'
            disabled: !!js process.platform !== 'win32'
          - id: tool-fs
            name: '@deepseek-ai/dsh-tool-fs'
            config:
              applyPatch: false
          - id: tool-fs-search
            name: '@deepseek-ai/dsh-tool-fs-search'
            config:
              sampleOverCapGlobResults: false
          - id: compaction
            name: cordis:group
            group: true
            isolate:
              compaction: true
            config:
              - id: compaction-basic
                name: '@deepseek-ai/dsh-compaction-basic'
              - id: command-compact
                name: '@deepseek-ai/dsh-command-compact'
- id: agent-preset-registry
  config:
    default: cstudio
- id: session-title-llm
  disabled: true
";

/// La version de `dsh` installée est-elle antérieure à la 0.3 ?
fn before_03(exe: &Path) -> bool {
    let out = win::hidden(exe).arg("--version").env("DSH_TELEMETRY_DISABLED", "1").stdin(std::process::Stdio::null()).output();
    out.is_ok_and(|o| older(&String::from_utf8_lossy(&o.stdout)))
}
fn older(version: &str) -> bool {
    let mut n = version.trim().trim_start_matches('v').split('.').map_while(|x| x.parse::<u32>().ok());
    matches!((n.next(), n.next()), (Some(0), Some(0..=2)))
}

/// Le script d'ouverture et les fichiers de réglage qu'il utilise.
fn script(name: &str, exe: &Path, port: u16, model: &str, folder: &Path, context: usize, vision: bool, old: bool) -> Result<(String, Vec<(PathBuf, String)>), String> {
    let model = safe(model)?;
    let url = format!("http://127.0.0.1:{port}");
    // Place gardée pour chaque réponse.
    let output = (context / 4).min(4096);
    let mut files = vec![];
    let mut env: Vec<(&str, String)> = vec![];
    let args = match name {
        "Claude Code" => {
            env.push(("ANTHROPIC_BASE_URL", url));
            env.push(("ANTHROPIC_AUTH_TOKEN", "cstudio".into()));
            env.push(("ANTHROPIC_API_KEY", String::new()));
            for k in ["ANTHROPIC_MODEL", "ANTHROPIC_DEFAULT_OPUS_MODEL", "ANTHROPIC_DEFAULT_SONNET_MODEL", "ANTHROPIC_DEFAULT_HAIKU_MODEL"] {
                env.push((k, model.into()));
            }
            env.push(("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()));
            env.push(("API_TIMEOUT_MS", "3600000".into()));
            // Sans cela il suppose un million de tokens et déborde la mémoire du modèle. Mais il résume la discussion
            // 13 000 tokens avant la fin annoncée : avec 16 384, c'était après chaque réponse. On en annonce 11 000 de
            // plus, et le résumé part 2 000 tokens avant la vraie fin (mesuré avec la 2.1.358).
            env.push(("CLAUDE_CODE_MAX_CONTEXT_TOKENS", (context + 11_000).to_string()));
            env.push(("CLAUDE_CODE_MAX_OUTPUT_TOKENS", output.to_string()));
            // Moins d'outils et de consignes à relire : un modèle local démarre bien plus vite.
            format!("--bare --tools Bash,Read,Edit,Write --append-system-prompt \"{}\"", guide(WITH_EDIT))
        }
        "opencode" => {
            // Son propre dossier : les serveurs MCP et greffons habituels rempliraient la mémoire du modèle.
            let home = base().join("connexions").join("opencode");
            let f = home.join("opencode").join("opencode.json");
            let v = json!({
                "$schema": "https://opencode.ai/config.json",
                "provider": {"cstudio": {"npm": "@ai-sdk/openai-compatible", "name": "CStudio", "options": {"baseURL": format!("{url}/v1"), "apiKey": "cstudio", "timeout": false},
                    "models": {model: {"name": model, "limit": {"context": context, "output": output}}}}},
                "model": format!("cstudio/{model}"), "small_model": format!("cstudio/{model}"),
                "agent": {"title": {"disable": true}},
            });
            files.push((f.clone(), serde_json::to_string_pretty(&v).unwrap_or_default()));
            // Les compétences écrites pour Claude rempliraient à elles seules la mémoire du modèle.
            env.push(("OPENCODE_DISABLE_CLAUDE_CODE", "1".into()));
            env.push(("OPENCODE_DISABLE_EXTERNAL_SKILLS", "1".into()));
            env.push(("XDG_CONFIG_HOME", env_path(&home)));
            String::new()
        }
        "Codex" => {
            // Son propre dossier : les greffons habituels ajoutent des dizaines de milliers de tokens à chaque demande.
            let home = base().join("connexions").join("codex");
            // Ses consignes, ses agents et ses compétences prenaient 6 700 tokens avant la question, contre 1 900 ainsi.
            let guide = home.join("consigne.md");
            let read = if cfg!(windows) { "Get-Content notes.txt" } else { "cat notes.txt" };
            files.push((guide.clone(), format!("{GUIDE} To read a file, run a command with exec_command, for example: {read}")));
            let guide = serde_json::to_string(&guide.to_string_lossy()).unwrap_or_default();
            files.push((home.join("config.toml"), format!(
                "model = \"{model}\"\nmodel_provider = \"cstudio\"\nmodel_context_window = {context}\nmodel_instructions_file = {guide}\nweb_search = \"disabled\"\n\n[features]\nmulti_agent = false\ngoals = false\n\n[skills]\ninclude_instructions = false\n\n[model_providers.cstudio]\nname = \"CStudio\"\nbase_url = \"{url}/v1\"\nwire_api = \"responses\"\nenv_key = \"CSTUDIO_API_KEY\"\nstream_idle_timeout_ms = 3600000\n"
            )));
            env.push(("CODEX_HOME", env_path(&home)));
            env.push(("CSTUDIO_API_KEY", "cstudio".into()));
            String::new()
        }
        "DeepSeek Harness" => {
            let home = base().join("connexions").join("dsh");
            let input = if vision { "[text, image]" } else { "[text]" };
            let route = format!("displayName: CStudio\napiKeyEnv: CSTUDIO_API_KEY\napi: openai-completions\nbaseURL: {url}/v1\nstreamIdleTimeoutMs: 3600000\nmodels:\n  - id: {model}\n    input: {input}\n    contextWindow: {context}\n    maxTokens: {output}\n");
            let pad = |n: usize| route.lines().map(|l| format!("{}{l}\n", " ".repeat(n))).collect::<String>();
            // Jusqu'à la 0.2, un seul connecteur porte tous les fournisseurs. Depuis la 0.3, chacun a le sien.
            let entry = if old {
                format!("- id: llm-pi-ai\n  config:\n    providers:\n      cstudio:\n{}", pad(8))
            } else {
                format!("- insert:\n    - id: llm-pi-ai-cstudio\n      name: '@deepseek-ai/dsh-llm-pi-ai/provider'\n      config:\n        provider: cstudio\n{}", pad(8))
            };
            files.push((home.join("cordis.patch.yml"), format!("{entry}{}- id: agent-default-model\n  config:\n    provider: cstudio\n    model: {model}\n", PRESET.replace("{GUIDE}", &guide(WITH_TOOLS)))));
            env.push(("DSH_HOME", env_path(&home)));
            env.push(("CSTUDIO_API_KEY", "cstudio".into()));
            env.push(("DSH_TELEMETRY_DISABLED", "1".into()));
            // Port libre au choix : l'application de bureau peut déjà être ouverte.
            "--profile web --port 0".to_owned()
        }
        _ => return Err("Outil inconnu.".into()),
    };
    #[cfg(windows)]
    let s = {
        let mut s = String::from("@echo off\r\nchcp 65001 >nul\r\n");
        s += &format!("title {name} avec CStudio\r\n");
        for (k, v) in env {
            s += &format!("set \"{k}={v}\"\r\n");
        }
        s += &format!("cd /d {}\r\ncall {} {args}\r\n", quoted(folder)?, quoted(exe)?);
        s
    };
    #[cfg(target_os = "macos")]
    let s = {
        let q = |t: &str| format!("'{}'", t.replace('\'', "'\\''"));
        let mut s = String::from("#!/bin/zsh\n");
        s += &format!("cd {} || exit 1\n", q(&folder.to_string_lossy()));
        for (k, v) in env {
            s += &format!("export {k}={}\n", q(&v));
        }
        if args.is_empty() {
            s += &format!("exec {}\n", q(&exe.to_string_lossy()));
        } else {
            s += &format!("exec {} {args}\n", q(&exe.to_string_lossy()));
        }
        s
    };
    Ok((s, files))
}

/// Démarre le moteur puis ouvre l'outil dans `folder`.
pub fn open(s: &Studio, a: &'static Agent, model: String, folder: PathBuf) {
    s.start("connexion", a.name, move |t| {
        let exe = a.find().ok_or("Cet outil n'est pas installé.")?;
        t.note("Démarrage du moteur");
        let port = t.studio.ensure()?;
        let st = t.studio.settings();
        let own = t.studio.choices().into_iter().find(|m| m.id == model).ok_or("Ce modèle n'est plus disponible.")?;
        let context = if own.online { own.context } else { st.context };
        let (cmd, files) = script(a.name, &exe, port, &model, &folder, context, own.sees, a.bin == "dsh" && before_03(&exe))?;
        let dir = base().join("connexions");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for (p, b) in files {
            std::fs::create_dir_all(p.parent().unwrap_or(&dir)).map_err(|e| e.to_string())?;
            std::fs::write(p, b).map_err(|e| e.to_string())?;
        }
        #[cfg(windows)]
        let f = dir.join(format!("{}.cmd", clean_name(a.name)));
        #[cfg(target_os = "macos")]
        let f = dir.join(format!("{}.command", clean_name(a.name)));
        std::fs::write(&f, cmd).map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755));
        }
        t.note("Chargement du modèle");
        load(port, &model, t.flag())?;
        #[cfg(windows)]
        win::open("cmd.exe", &format!("/k \"\"{}\"\"", f.display()), false)?;
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("/usr/bin/open")
                .arg("-a")
                .arg("Terminal")
                .arg(&f)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
        }
        Ok(if a.bin == "dsh" {
            // Il ouvre toujours son dossier à lui, et ne sait pas en recevoir un autre au démarrage.
            format!("Ouvert dans ton navigateur. Choisis-y ton dossier avec « Add workspace » : {}. Garde configmam ouvert.", folder.display())
        } else {
            "Ouvert dans une nouvelle fenêtre. Garde configmam ouvert.".into()
        })
    });
}

fn clean_name(s: &str) -> String {
    s.to_lowercase().replace(' ', "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn scripts_stay_harmless() {
        let go = |n: &str, m: &str, d: &str| script(n, Path::new("C:\\outils\\x.cmd"), 11500, m, Path::new(d), 16384, false, false);
        for a in AGENTS {
            let (s, f) = go(a.name, "Qwen3-4B", "D:\\mes projets\\100%").unwrap();
            assert!(s.contains("11500") || f.iter().any(|x| x.1.contains("11500")), "{}", a.name);
            assert!(s.contains("cd /d \"D:\\mes projets\\100%%\""));
        }
        // La consigne traverse un .cmd et un fichier YAML entre apostrophes.
        assert!(guide(WITH_EDIT).chars().all(|c| c.is_ascii_alphanumeric() || " .,:_".contains(c)));
        let (s, _) = go("Claude Code", "x", "C:\\").unwrap();
        assert!(guide(WITH_EDIT).contains("old_string") && s.contains(&format!("--append-system-prompt \"{}\"", guide(WITH_EDIT))));
        assert!(s.contains("CLAUDE_CODE_MAX_CONTEXT_TOKENS=27384") && s.contains("CLAUDE_CODE_MAX_OUTPUT_TOKENS=4096"));
        let (_, f) = go("DeepSeek Harness", "x", "C:\\").unwrap();
        assert!(f[0].1.contains("streamIdleTimeoutMs") && f[0].1.contains(&guide(WITH_TOOLS)) && f[0].1.contains("default: cstudio"));
        assert!(older("0.2.2-rc.5\r\n") && !older("0.3.0-rc.4") && !older("1.0.0") && !older(""));
        assert!(go("Codex", "x & calc", "C:\\").is_err());
        assert!(go("Codex", "x", "C:\\a\" & calc").is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn shell_scripts_stay_harmless() {
        let go = |n: &str, m: &str, d: &str| script(n, Path::new("/Applications/x.app/Contents/MacOS/x"), 11500, m, Path::new(d), 16384, false, false);
        for a in AGENTS {
            let (s, f) = go(a.name, "Qwen3-4B", "/Users/moi/100%").unwrap();
            assert!(s.contains("11500") || f.iter().any(|x| x.1.contains("11500")) || a.name == "Claude Code", "{}", a.name);
            assert!(s.starts_with("#!/bin/zsh"));
            assert!(s.contains("cd '/Users/moi/100%'"));
        }
        assert!(go("Codex", "x & calc", "/tmp").is_err());
        let (s, _) = go("Codex", "x", "/tmp/a'b").unwrap();
        assert!(s.contains("cd '/tmp/a'\\''b'"));
    }
}
