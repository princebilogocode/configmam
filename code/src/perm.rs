//! Ce que le modèle peut faire sans demander.
//!
//! Le doute profite toujours à la question : une commande qu'on ne sait pas découper n'est jamais lancée d'office.

use crate::conf::{real, remote, resolve, within};
use regex::Regex;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Mode {
    #[default]
    Normal,
    /// Les modifications de fichiers du projet passent sans question.
    Edits,
    /// Lecture seule, jusqu'à ce que le plan soit accepté.
    Plan,
    /// Comme Edits, et le modèle juge les commandes ordinaires ; le reste est demandé.
    Auto,
    /// Tout passe, sauf ce qui est interdit.
    Free,
}
impl Mode {
    pub fn parse(t: &str) -> Option<Mode> {
        Some(match t {
            "default" | "normal" => Mode::Normal,
            "acceptEdits" | "edits" => Mode::Edits,
            "plan" => Mode::Plan,
            "auto" => Mode::Auto,
            "bypassPermissions" | "free" => Mode::Free,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::Normal => "default",
            Mode::Edits => "acceptEdits",
            Mode::Plan => "plan",
            Mode::Auto => "auto",
            Mode::Free => "bypassPermissions",
        }
    }
}

/// Ce que touche un appel d'outil.
#[derive(Clone, Debug, PartialEq)]
pub enum Touch {
    Nothing,
    Read(PathBuf),
    Edit(PathBuf),
    Shell(String),
    Net(String),
    /// Outil d'un serveur MCP, nom complet.
    Mcp(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Yes,
    No(String),
    /// La règle qui éviterait de reposer la question, s'il y en a une raisonnable.
    Ask(Option<String>),
}

#[derive(Clone, Default)]
pub struct Rules {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    /// Dossiers où travailler, le premier étant celui du projet.
    pub roots: Vec<PathBuf>,
    /// Dossier des notes que l'outil garde sur ce projet : il y lit et y écrit du Markdown sans demander.
    pub memory: Option<PathBuf>,
}

/// Un motif de fichiers : `**`, `*`, `?`, `{a,b}`.
pub fn glob(p: &str) -> Option<Regex> {
    let mut r = String::from(if cfg!(windows) { "(?i)^" } else { "^" });
    let (mut it, mut open) = (p.chars().peekable(), 0);
    while let Some(c) = it.next() {
        match c {
            '*' if it.next_if_eq(&'*').is_some() => r += if it.next_if_eq(&'/').is_some() { "(?:.*/)?" } else { ".*" },
            '*' => r += "[^/]*",
            '?' => r += "[^/]",
            '{' => {
                open += 1;
                r += "(?:";
            }
            '}' if open > 0 => {
                open -= 1;
                r += ")";
            }
            ',' if open > 0 => r += "|",
            c => r += &regex::escape(c.encode_utf8(&mut [0; 4])),
        }
    }
    Regex::new(&(r + "$")).ok()
}

/// Une commande simple, et ce qui la sépare de la suivante.
#[derive(Default, Debug)]
struct Part {
    v: Vec<String>,
    /// Mots que le shell remplacerait par des noms de fichiers.
    wild: Vec<bool>,
    then: &'static str,
}
/// Les seuls blancs du shell. Pour Unicode, une espace insécable en est un aussi ; pour bash, c'est une lettre.
const BLANK: [char; 3] = [' ', '\t', '\n'];
/// Une commande par élément, chacune en mots. `None` si le shell y ferait autre chose que lancer ces mots.
fn split(cmd: &str) -> Option<Vec<Part>> {
    let mut all: Vec<Part> = vec![];
    let mut now = Part::default();
    let mut w: Option<(String, bool)> = None;
    // Un chiffre entre guillemets est un mot, pas un numéro de sortie.
    let mut quoted = false;
    let mut it = cmd.trim_matches(BLANK).chars().peekable();
    while let Some(c) = it.next() {
        quoted = quoted && w.is_some() || matches!(c, '\'' | '"' | '\\');
        match c {
            '\'' => {
                let s = &mut w.get_or_insert_default().0;
                loop {
                    match it.next()? {
                        '\'' => break,
                        c => s.push(c),
                    }
                }
            }
            '"' => {
                let s = &mut w.get_or_insert_default().0;
                loop {
                    match it.next()? {
                        '"' => break,
                        '$' | '`' => return None,
                        '\\' => match it.next()? {
                            c @ ('"' | '\\' | '$' | '`') => s.push(c),
                            '\n' => {}
                            c => s.extend(['\\', c]),
                        },
                        c => s.push(c),
                    }
                }
            }
            '\\' => match it.next()? {
                '\n' => {}
                c => w.get_or_insert_default().0.push(c),
            },
            ' ' | '\t' => now.word(&mut w),
            '&' | '|' | ';' | '\n' => {
                let two = matches!(c, '&' | '|') && it.next_if_eq(&c).is_some();
                // « &> » redirige sans finir la commande : la suite en ferait encore partie.
                if c == '&' && !two && it.peek() == Some(&'>') {
                    return None;
                }
                if c == '|' && !two {
                    it.next_if_eq(&'&');
                }
                now.word(&mut w);
                if now.v.is_empty() && c != '\n' {
                    return None;
                }
                now.then = match (c, two) {
                    ('&', true) => "&&",
                    ('|', true) => "||",
                    ('&', _) => "&",
                    ('|', _) => "|",
                    _ => ";",
                };
                if !now.v.is_empty() {
                    all.push(std::mem::take(&mut now));
                }
            }
            // Seules sorties admises : vers rien, ou les erreurs avec le reste.
            '>' => {
                if w.as_ref().is_some_and(|x| !x.0.is_empty() && x.0.chars().all(|c| c.is_ascii_digit())) {
                    if quoted || !matches!(w.take().unwrap().0.as_str(), "1" | "2") {
                        return None;
                    }
                } else {
                    now.word(&mut w);
                }
                let rest: String = it.clone().collect();
                let n = if rest.starts_with("&1") || rest.starts_with("&2") {
                    2
                } else {
                    let t = rest.trim_start_matches('>').trim_start_matches([' ', '\t']);
                    if !t.starts_with("/dev/null") {
                        return None;
                    }
                    rest.len() - t.len() + 9
                };
                if rest[n..].starts_with(|c: char| !BLANK.contains(&c) && !";|&".contains(c)) {
                    return None;
                }
                for _ in 0..rest[..n].chars().count() {
                    it.next();
                }
            }
            '$' | '`' | '(' | ')' | '{' | '}' | '<' | '\r' => return None,
            '#' if w.is_none() => return None,
            c if c.is_control() || !c.is_ascii() && c.is_whitespace() => return None,
            c => {
                let w = w.get_or_insert_default();
                w.1 |= matches!(c, '*' | '?' | '[');
                w.0.push(c);
            }
        }
    }
    now.word(&mut w);
    if !now.v.is_empty() {
        now.then = "";
        all.push(now);
    }
    const WORDS: [&str; 19] = ["if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac", "select", "function", "time", "!", "[[", "coproc", "in"];
    let odd = |p: &Part| p.v[0].contains('=') || p.wild[0] || WORDS.contains(&p.v[0].as_str());
    (!all.is_empty() && !all.iter().any(odd)).then_some(all)
}
impl Part {
    fn word(&mut self, w: &mut Option<(String, bool)>) {
        if let Some((t, wild)) = w.take() {
            self.v.push(t);
            self.wild.push(wild);
        }
    }
}
/// PowerShell a ses propres règles : « \ » y est une lettre, et plusieurs guillemets, tirets et espaces d'Unicode y comptent.
fn split_ps(cmd: &str) -> Option<Vec<Part>> {
    let mut all: Vec<Part> = vec![];
    let mut now = Part::default();
    let mut w: Option<(String, bool)> = None;
    let mut it = cmd.trim_matches(BLANK).chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\'' | '"' => {
                if w.is_some() {
                    return None;
                }
                let mut s = String::new();
                loop {
                    match it.next()? {
                        x if x == c => break,
                        '$' | '`' if c == '"' => return None,
                        x if !x.is_ascii() && !x.is_alphanumeric() => return None,
                        x => s.push(x),
                    }
                }
                if it.peek().is_some_and(|n| !" \t;|\n".contains(*n)) {
                    return None;
                }
                w = Some((s, false));
            }
            ' ' | '\t' => now.word(&mut w),
            '|' | ';' | '\n' => {
                now.word(&mut w);
                if now.v.is_empty() && c != '\n' {
                    return None;
                }
                now.then = if c == '|' { "|" } else { ";" };
                if !now.v.is_empty() {
                    all.push(std::mem::take(&mut now));
                }
            }
            c if c.is_alphanumeric() || "\\/.-_:*?[]+=~!^".contains(c) => w.get_or_insert_default().0.push(c),
            _ => return None,
        }
    }
    now.word(&mut w);
    if !now.v.is_empty() {
        now.then = "";
        all.push(now);
    }
    (!all.is_empty()).then_some(all)
}

const GIT: &str = "stat shortstat numstat name-only name-status summary compact-summary oneline graph decorate all cached staged short branch porcelain patch no-patch color no-color word-diff since= until= after= before= author= committer= grep= max-count= skip= format= pretty date= follow reverse merges no-merges first-parent abbrev abbrev-commit abbrev-ref untracked-files ignored show-toplevel show-current show-prefix is-inside-work-tree git-dir verify tags always long others modified deleted exclude-standard unified= ignore-all-space ignore-space-change ignore-blank-lines minimal histogram diff-filter= find-renames no-renames no-ext-diff no-textconv heading count numbered email line-number ignore-case files-with-matches stage left-right relative remotes heads full-index raw topo-order date-order check show-stash ahead-behind";
/// Les options connues d'une commande de lecture : lettres seules (« # » : un nombre, comme -20), lettres suivies d'une valeur,
/// et noms longs, « = » pour ceux qui exigent une valeur. Aucune n'écrit, ne lance ni n'ouvre un fichier : tout le reste demande.
fn options(name: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match name {
        "pwd" => ("LP", "", ""),
        "uname" => ("asrmnpo", "", ""),
        "whoami" | "basename" | "dirname" | "realpath" | "seq" => ("", "", ""),
        "which" => ("a", "", ""),
        "tr" => ("cCds", "", ""),
        "uniq" => ("cdiu", "fs", "count repeated unique ignore-case"),
        "ls" => ("aAbBcCdFgGhiklmnopqrRsStuUvxX1", "", "all almost-all human-readable color recursive reverse sort time size directory group-directories-first full-time time-style classify"),
        "cat" => ("AbeEnstTuv", "", "number number-nonblank show-all squeeze-blank"),
        "head" | "tail" => ("#qv", "nc", "lines= bytes= quiet verbose"),
        "wc" => ("lwcmL", "", "lines words bytes chars max-line-length"),
        "stat" => ("t", "c", "format= printf= terse"),
        "du" => ("ahsckmb", "d", "all human-readable summarize total max-depth= apparent-size bytes"),
        "df" => ("hTk", "", "human-readable"),
        "cut" => ("sn", "dfcb", "delimiter= fields= characters= complement output-delimiter= only-delimited"),
        "cmp" => ("bls", "n", ""),
        "nl" => ("p", "bdfhilnsvw", ""),
        "file" => ("bi", "", "brief mime mime-type mime-encoding"),
        "sort" => ("bdfghinMRrVsuc", "kt", "reverse unique numeric-sort human-numeric-sort ignore-case version-sort general-numeric-sort key= field-separator= stable check"),
        "diff" => ("abBEiNqstTuwyp", "UCW", "unified brief side-by-side color ignore-all-space ignore-space-change ignore-blank-lines ignore-case suppress-common-lines width= text"),
        "tree" => ("adfisDhpugACJvtrcU", "LIP", "dirsfirst du noreport prune gitignore"),
        "grep" | "egrep" | "fgrep" => (
            "#EFGPwxivncloLhHsqrabTZ", "ABCme",
            "include= exclude= exclude-dir= color colour line-number ignore-case word-regexp line-regexp recursive files-with-matches files-without-match count only-matching context= after-context= before-context= max-count= no-messages with-filename no-filename fixed-strings extended-regexp perl-regexp basic-regexp regexp= invert-match binary-files= text quiet",
        ),
        "rg" => (
            "inwlcvsSFNHIuxUPqo", "ABCmegtTj",
            "files hidden no-ignore count type= type-not= glob= iglob= line-number no-line-number ignore-case smart-case case-sensitive files-with-matches files-without-match max-count= max-depth= context= after-context= before-context= fixed-strings word-regexp multiline json stats sort= color= heading no-heading regexp= only-matching invert-match trim pcre2 vimgrep with-filename no-filename quiet",
        ),
        // Une même lettre change de sens d'une commande Git à l'autre : une table pour chacune.
        "git log" | "git show" | "git shortlog" => ("#pswabcmMCRzUiEFPe", "nSGL", GIT),
        "git diff" => ("#pswabcmMCRzU", "SG", GIT),
        "git status" => ("subvz", "", GIT),
        "git blame" => ("#eswlftpbcnMC", "L", GIT),
        "git ls-files" => ("cdmosutkvz", "x", GIT),
        "git grep" => ("#inwvEFPGlLcohHIqWpr", "ABCem", GIT),
        "git rev-parse" | "git describe" => ("", "", GIT),
        "git branch" | "git remote" | "git tag" | "git stash" => ("arvl", "", "list show-current all"),
        _ => return None,
    })
}
/// Options données (nom, valeur) et rang des autres mots. `None` dès qu'une option n'est pas connue.
fn read_args(name: &str, a: &[String]) -> Option<(Vec<String>, Vec<usize>)> {
    let (flags, vals, long) = options(name)?;
    let (mut given, mut plain, mut i, mut over) = (vec![], vec![], 0, false);
    while i < a.len() {
        let w = a[i].as_str();
        if over || w == "-" || !w.starts_with('-') {
            plain.push(i);
        } else if w == "--" {
            over = true;
        } else if let Some(l) = w.strip_prefix("--") {
            let (n, v) = l.split_once('=').map_or((l, None), |(n, v)| (n, Some(v)));
            let needs = long.split(' ').any(|x| x.strip_suffix('=') == Some(n));
            if n.is_empty() || !needs && !long.split(' ').any(|x| x == n) {
                return None;
            }
            if needs && v.is_none() && name.starts_with("git") {
                return None; // le mot suivant pourrait être un chemin
            }
            if needs && v.is_none() {
                i += 1;
                a.get(i)?;
            }
            given.push(n.into());
        } else if name == "git status" && ["-uno", "-uall", "-unormal"].contains(&w) {
            given.push("u".into());
        } else {
            for (k, c) in w.char_indices().skip(1) {
                if vals.contains(c) {
                    given.push(c.into());
                    if k + c.len_utf8() == w.len() {
                        i += 1;
                        a.get(i)?;
                    }
                    break;
                }
                if !(c.is_ascii_digit() && flags.contains('#')) && (c == '#' || !flags.contains(c)) {
                    return None;
                }
                given.push(c.into());
            }
        }
        i += 1;
    }
    Some((given, plain))
}

/// Le dépôt Git où `at` se trouve ne lancera-t-il rien de lui-même ? Ses réglages peuvent nommer des programmes,
/// et un dossier reçu tout fait peut contenir un dépôt préparé pour ça. Seule une forme ordinaire et connue est admise.
fn tame(at: &Path) -> bool {
    for d in at.ancestors() {
        // Un dépôt « nu », rangé dans un dossier quelconque.
        if d.join("HEAD").symlink_metadata().is_ok() {
            return false;
        }
        let g = d.join(".git");
        if g.symlink_metadata().is_err() {
            continue;
        }
        // Un dépôt incomplet serait ignoré par Git, qui prendrait celui du dossier au-dessus.
        let own = |n: &str, dir: bool| g.join(n).symlink_metadata().is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir() == dir && !odd(&m));
        let text = |n: &str| std::fs::read_to_string(g.join(n)).unwrap_or_default();
        let head = text("HEAD");
        let named = head.starts_with("ref: refs/") || matches!(head.trim_end().len(), 40 | 64) && head.trim_end().chars().all(|c| c.is_ascii_hexdigit());
        return g.symlink_metadata().is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
            && own("HEAD", false) && own("config", false) && own("objects", true) && own("refs", true) && named
            // Ces fichiers renvoient à un autre dépôt, à d'autres réglages, ou à une autre machine.
            && ["commondir", "config.worktree", "modules", "objects/info/alternates", "gitdir"].iter().all(|n| g.join(n).symlink_metadata().is_err())
            && d.join(".gitmodules").symlink_metadata().is_err()
            && std::fs::read_to_string(g.join("config")).is_ok_and(|t| plain_config(&t));
    }
    true
}
/// Variables sous lesquelles une commande Git de lecture est lancée : elles l'emportent sur les réglages du dépôt.
pub const CALM: [(&str, &str); 10] = [
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_CONFIG_COUNT", "4"),
    ("GIT_CONFIG_KEY_0", "core.fsmonitor"),
    ("GIT_CONFIG_VALUE_0", "false"),
    ("GIT_CONFIG_KEY_1", "safe.bareRepository"),
    ("GIT_CONFIG_VALUE_1", "explicit"),
    ("GIT_CONFIG_KEY_2", "core.hooksPath"),
    ("GIT_CONFIG_VALUE_2", "/dev/null"),
    ("GIT_CONFIG_KEY_3", "diff.ignoreSubmodules"),
    ("GIT_CONFIG_VALUE_3", "all"),
];
fn plain_config(t: &str) -> bool {
    static HEAD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"^\[([A-Za-z0-9.-]+)(?:[ \t]+"([^"\\\]]*)")?\]$"#).unwrap());
    let (mut section, mut sub) = (String::new(), String::new());
    for l in t.split('\n').map(|l| l.trim_matches([' ', '\t', '\r'])).filter(|l| !l.is_empty() && !l.starts_with(['#', ';'])) {
        if l.ends_with('\\') || l.chars().any(|c| c.is_control() && c != '\t') {
            return false;
        }
        if l.starts_with('[') {
            let Some(h) = HEAD.captures(l) else { return false };
            (section, sub) = (h[1].to_lowercase(), h.get(2).map_or(String::new(), |m| m.as_str().to_owned()));
            continue;
        }
        let (k, v) = l.split_once('=').unwrap_or((l, ""));
        let (k, v) = (k.trim_end().to_lowercase(), v.trim());
        let ok = match section.as_str() {
            "core" => ["repositoryformatversion", "filemode", "bare", "logallrefupdates", "ignorecase", "symlinks", "precomposeunicode", "autocrlf", "eol", "longpaths", "quotepath", "safecrlf", "hookspath"].contains(&k.as_str()),
            "remote" => ["url", "pushurl", "fetch", "tagopt", "prune", "gh-resolved"].contains(&k.as_str()),
            "extensions" => ["objectformat", "refstorage"].contains(&k.as_str()),
            "branch" | "user" | "pull" | "push" | "init" | "color" | "gui" => true,
            "lfs" => ["repositoryformatversion", "url", "access"].contains(&k.as_str()),
            "filter" => sub == "lfs" && matches!((k.as_str(), v), ("clean", "git-lfs clean -- %f") | ("smudge", "git-lfs smudge -- %f") | ("process", "git-lfs filter-process") | ("required", "true")),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}
/// Un fichier « système » peut être un lien à la façon de Cygwin : Git Bash le suivrait, Windows y voit un fichier ordinaire.
fn odd(_m: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        _m.file_attributes() & 4 != 0
    }
    #[cfg(not(windows))]
    false
}
fn shortcut(p: &Path) -> bool {
    cfg!(windows)
        && p.ancestors().filter(|a| a.file_name().is_some()).any(|a| match a.symlink_metadata() {
            Ok(m) => m.is_file() && odd(&m),
            Err(_) => a.with_file_name(format!("{}.lnk", a.file_name().unwrap().to_string_lossy())).symlink_metadata().is_ok(),
        })
}
fn same(a: &Path, b: &Path) -> bool {
    within(a, b) && within(b, a)
}
/// Découpage grossier, pour repérer une commande interdite même cachée dans une construction compliquée.
/// Les seules commandes que le modèle peut permettre en mode automatique : compiler, tester, vérifier, lancer un script du projet.
/// Une liste d'interdits oublie toujours quelque chose : ce qui n'est pas ici est demandé à l'utilisateur.
pub fn ordinary(cmd: &str) -> bool {
    const TOOLS: [&str; 9] = ["pytest", "unittest", "mypy", "ruff", "flake8", "black", "py_compile", "compileall", "pylint"];
    if grave(cmd) {
        return false;
    }
    let bare = cmd.replace("2>&1", " ").replace("2>/dev/null", " ");
    // Des guillemets autour d'un séparateur donnent un morceau inconnu, donc une question : c'est voulu.
    bare.split([';', '&', '|', '\n', '\r']).filter(|p| !p.trim().is_empty()).all(|p| {
        let clean = p.replace(['"', '\''], " ");
        let w: Vec<&str> = clean.split_whitespace().collect();
        // Rien hors du dossier de travail.
        if w.iter().any(|x| x.starts_with(['/', '\\', '~', '%', '$', '@']) || x.contains(':') && x.contains(['/', '\\']) || x.contains("=/") || x.split(['/', '\\', '=']).any(|c| c == "..")) {
            return false;
        }
        let (Some(first), rest) = (w.first(), w.get(1..).unwrap_or(&[])) else { return false };
        let sub = |l: &[&str]| rest.first().is_some_and(|a| l.contains(a));
        match first.trim_end_matches(".exe").trim_end_matches(".cmd") {
            "cargo" => sub(&["build", "b", "test", "t", "check", "c", "clippy", "run", "r", "fmt", "bench", "doc", "nextest"]) && !rest.iter().any(|a| a.starts_with("--config")),
            "npm" | "pnpm" | "yarn" | "bun" => sub(&["test", "t", "run", "start", "build", "lint", "typecheck"]),
            "go" => sub(&["test", "build", "vet", "run", "fmt"]) && !rest.iter().any(|a| a.contains("exec")),
            "dotnet" => sub(&["build", "test", "run"]),
            "make" | "cmake" | "ctest" | "ninja" | "pytest" | "mypy" | "ruff" | "flake8" | "pylint" | "black" | "tsc" | "eslint" | "jest" | "vitest" | "rustc" | "gcc" | "g++" | "clang" | "clang++" | "javac" | "echo" | "ls" | "wc" | "head" | "tail" | "grep" | "cat" | "pwd" | "cd" => true,
            n if n == "node" || n == "py" || n == "python" || n.strip_prefix("python").is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.')) => {
                let mut it = rest.iter();
                loop {
                    match it.next() {
                        None => break false,
                        Some(&"-m") => break n != "node" && it.next().is_some_and(|t| TOOLS.contains(t)),
                        Some(a) if a.starts_with('-') => {
                            if !["-u", "-B", "-3", "-v", "--test"].contains(a) {
                                break false;
                            }
                        }
                        Some(a) => break [".py", ".js", ".mjs", ".cjs", ".ts"].iter().any(|x| a.ends_with(x)),
                    }
                }
            }
            _ => false,
        }
    })
}
/// Une commande que le modèle ne peut pas permettre seul : elle efface, publie, sort du PC, change le système ou cache ce qu'elle fait.
/// Volontairement large : au moindre doute, c'est l'utilisateur qui répond.
pub fn grave(cmd: &str) -> bool {
    const WORDS: &str = " rm rmdir unlink del erase rd ri rni remove-item clear-content clear-item shred dd truncate mkfs format fdisk diskpart diskutil sudo doas runas su shutdown reboot halt restart-computer stop-computer kill pkill killall taskkill stop-process spps reg regedit set-itemproperty new-itemproperty schtasks at crontab launchctl systemctl service sc net netsh chmod chown chgrp chattr icacls takeown attrib eval iex invoke-expression exec source ssh scp sftp rsync nc ncat netcat telnet ftp curl wget iwr irm invoke-webrequest invoke-restmethod start-bitstransfer bitsadmin certutil gpg security cmdkey vaultcmd gh glab aws gcloud az kubectl helm terraform pulumi ansible docker podman wsl vercel netlify heroku fly wrangler firebase osascript cscript wscript mshta rundll32 regsvr32 msiexec winget choco scoop brew apt apt-get yum dnf pacman snap powershell pwsh cmd bash sh zsh fish dash xargs parallel base64 psql mysql mongo mongosh redis-cli sqlite3 start start-process invoke-item ii new-object add-type set-executionpolicy mv move move-item ln mklink cp copy copy-item xcopy robocopy tee tee-object install uninstall set-content add-content out-file new-item patch deploy publish push release upload ";
    const PAIRS: [(&str, &str); 6] = [
        ("git", " push reset clean checkout restore rebase filter-branch filter-repo gc reflog config remote update-ref credential submodule switch branch stash tag am apply merge pull clone fetch worktree "),
        ("npm", " publish unpublish login logout token owner adduser config deprecate dist-tag access install i ci add exec uninstall "),
        ("cargo", " publish login logout owner yank install uninstall "),
        ("pnpm", " publish login config dlx add install i remove "),
        ("yarn", " publish login npm dlx add install remove "),
        ("pip", " install uninstall config download "),
    ];
    const HIDDEN: [&str; 21] = [".ssh", ".aws", ".env", ".npmrc", ".netrc", ".pypirc", "id_rsa", "id_ed25519", "credential", "password", "passwd", "secret", "token", "api_key", "apikey", "$(", "`", "${", "%appdata%", "/dev/", "-encodedcommand"];
    // Ce qui règle un outil ou se lance tout seul plus tard.
    const GUARDED: [&str; 17] = [".git/", ".git\\", ".gitconfig", ".gitmodules", ".cstudio", ".claude", ".vscode", ".idea", ".husky", ".cargo", ".mcp.json", ".bashrc", ".bash_profile", ".zshrc", ".zprofile", ".profile", ".envrc"];
    let low = cmd.to_lowercase();
    if GUARDED.iter().chain(&HIDDEN).any(|h| low.contains(h)) {
        return true;
    }
    if HIDDEN.iter().any(|h| low.contains(h)) || low.chars().count() > 600 || low.contains("http://") || low.contains("https://") {
        return true;
    }
    let clean: String = low.chars().map(|c| if c.is_alphanumeric() || "-_./\\:".contains(c) { c } else { ' ' }).collect();
    let words: Vec<&str> = clean.split_whitespace().map(|w| {
        let n = w.rsplit(['/', '\\']).next().unwrap_or(w);
        [".exe", ".cmd", ".bat", ".com"].iter().find_map(|x| n.strip_suffix(x)).unwrap_or(n)
    }).collect();
    let has = |l: &str, w: &str| !w.is_empty() && l.contains(&format!(" {w} "));
    if words.iter().any(|w| has(WORDS, w)) {
        return true;
    }
    if PAIRS.iter().any(|(p, l)| words.iter().any(|w| w == p || *p == "pip" && w.starts_with("pip") || *p == "npm" && matches!(*w, "npx" | "bunx" | "uvx" | "pipx")) && (words.iter().any(|w| has(l, w)) || words.iter().any(|w| matches!(*w, "npx" | "bunx" | "uvx" | "pipx")))) {
        return true;
    }
    // Du code donné sur la ligne de commande : ce qu'il fait ne se voit pas d'un coup d'œil.
    let runs = words.iter().any(|w| ["python", "py", "node", "deno", "bun", "ruby", "perl", "php", "lua", "awk", "gawk", "find", "sed"].iter().any(|p| w.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.') == *p));
    // Une redirection hors du projet, ou vers un fichier quelconque.
    let writes = low.replace("2>&1", "").replace("2>/dev/null", "").contains('>');
    runs && words.iter().any(|w| matches!(*w, "-c" | "-e" | "-p" | "-r" | "--eval" | "--print" | "-exec" | "-execdir" | "-ok" | "-delete" | "-i" | "-" | "eval" | "-m" ) && !(*w == "-m" && words.iter().any(|w| matches!(*w, "pytest" | "unittest" | "mypy" | "ruff" | "flake8" | "black" | "py_compile"))) || w.contains("system")) || writes
}
fn loose(cmd: &str) -> Vec<String> {
    const LEAD: [&str; 21] = ["if", "then", "else", "elif", "do", "while", "until", "time", "!", "sudo", "doas", "env", "command", "exec", "builtin", "nohup", "nice", "timeout", "xargs", "eval", "&"];
    let mut out = vec![];
    for s in cmd.split([';', '&', '|', '\n', '(', ')', '`', '{', '}']) {
        let bare: String = s.chars().filter(|c| !matches!(c, '"' | '\'' | '\\')).collect();
        for s in [s.trim().trim_start_matches(['$', '"', '\'']).trim_end_matches(['"', '\'']), bare.trim()] {
            let mut w: Vec<&str> = s.split_whitespace().collect();
            out.push(w.join(" "));
            // « then rm », « X=1 rm », « /bin/rm », « RM » : c'est toujours rm.
            while w.first().is_some_and(|x| LEAD.contains(x) || x.contains('=') && !x.starts_with(['=', '-'])) {
                w.remove(0);
                out.push(w.join(" "));
            }
            if let Some(x) = w.first() {
                let n = x.rsplit(['/', '\\']).next().unwrap_or(x).to_lowercase();
                let n = n.strip_suffix(".exe").unwrap_or(&n).to_owned();
                out.push(std::iter::once(n.as_str()).chain(w[1..].iter().copied()).collect::<Vec<_>>().join(" "));
            }
        }
    }
    out.retain(|s| !s.is_empty());
    out.dedup();
    out
}

impl Rules {
    fn inside(&self, p: &Path) -> bool {
        !remote(p) && {
            let r = real(p);
            !remote(&r) && self.roots.iter().any(|x| within(&r, &real(x)))
        }
    }
    /// Ce mot, lu comme un chemin, reste-t-il dans le projet ?
    fn stays(&self, cwd: &Path, a: &str) -> bool {
        let two = a.chars().take(2).filter(|c| matches!(c, '/' | '\\')).count() == 2;
        // « ~nom » désigne le dossier de quelqu'un ; bash le remplace aussi après « = » et « : ».
        if two || a.starts_with('~') || a.contains("=~") || a.contains(":~") {
            return false;
        }
        // « lien/.. » mène au-dessus de la cible du lien, pas là où le texte le laisse croire.
        let mut below = false;
        for w in a.split(['/', '\\']) {
            match w {
                "" | "." => {}
                ".." if below => return false,
                ".." => {}
                _ => below = true,
            }
        }
        if cfg!(windows) {
            let b = a.as_bytes();
            // « C:x » dépend du dossier courant de ce disque ; « /etc » appartient à Git Bash, « /c/ » est un disque.
            let drive = b.len() > 1 && b[1] == b':' && !matches!(b.get(2), Some(b'/' | b'\\'));
            let own = b.first() == Some(&b'/') && !(b.len() > 1 && b[1].is_ascii_alphabetic() && matches!(b.get(2), None | Some(b'/')));
            if drive || own || a.starts_with('\\') {
                return false;
            }
        }
        self.inside(&resolve(cwd, a))
    }
    fn denied(&self, p: &Path, cwd: &Path) -> bool {
        self.any(&self.deny, "Read", &Touch::Read(p.into()), cwd, false)
    }
    /// Une commande de lecture connue nomme-t-elle un fichier interdit ? Elle est alors refusée, pas proposée.
    fn exposes(&self, cmd: &str, parts: Option<&[Part]>, cwd: &Path) -> bool {
        const READERS: [&str; 49] = [
            "cat", "tac", "nl", "head", "tail", "less", "more", "bat", "sed", "awk", "gawk", "grep", "egrep", "fgrep", "rg", "ag", "cut", "sort", "uniq", "wc", "diff", "cmp", "comm", "paste", "od", "xxd", "hexdump",
            "strings", "base64", "jq", "yq", "cp", "mv", "source", ".", "tee", "dd", "type", "get-content", "gc", "select-string", "sls", "copy-item", "move-item", "import-csv", "findstr", "copy", "move", "format-hex",
        ];
        const GIT: [&str; 7] = ["show", "diff", "log", "blame", "grep", "cat-file", "annotate"];
        if !self.deny.iter().any(|r| r.trim_start().starts_with("Read")) {
            return false;
        }
        let split = loose(cmd).into_iter().map(|l| l.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
        let mut dirs = vec![cwd.to_path_buf()];
        for v in split.chain(parts.into_iter().flatten().map(|p| p.v.clone())) {
            let Some(n) = v.first().map(|n| n.to_lowercase()) else { continue };
            if matches!(n.as_str(), "cd" | "pushd" | "set-location") {
                dirs.extend(v.get(1).map(|d| resolve(&dirs[dirs.len() - 1], d)));
                continue;
            }
            let git = n == "git" && v.iter().any(|a| GIT.contains(&a.as_str()));
            // « < .env » lit aussi, quel que soit le programme.
            let known = git || READERS.contains(&n.as_str());
            for (i, w) in v.iter().enumerate().skip(1) {
                let from = w.starts_with('<') || v[i - 1] == "<";
                if !known && !from {
                    continue;
                }
                let w = w.trim_matches(['"', '\'', '<', '>', ',']);
                let tails = [Some(w), w.split_once('=').map(|x| x.1), w.split_once(':').map(|x| x.1).filter(|_| git)];
                if tails.into_iter().flatten().filter(|w| !w.is_empty()).any(|w| dirs.iter().any(|d| self.reaches(d, w))) {
                    return true;
                }
            }
        }
        false
    }
    fn reaches(&self, at: &Path, w: &str) -> bool {
        if !w.contains(['*', '?', '[']) {
            return self.denied(&resolve(at, w), at);
        }
        let (up, last) = w.rsplit_once('/').unwrap_or((".", w));
        let Some(g) = glob(last).filter(|_| !up.contains(['*', '?', '['])) else { return false };
        let dir = resolve(at, up);
        !remote(&dir) && std::fs::read_dir(&dir).is_ok_and(|l| l.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            // Le shell ne met pas les fichiers cachés dans « * ».
            (last.starts_with('.') || !n.starts_with('.')) && g.is_match(&n) && self.denied(&dir.join(&n), at)
        }))
    }
    /// Un fichier que les règles interdisent de lire, même trouvé par une recherche.
    pub fn hidden(&self, p: &Path) -> bool {
        self.deny.iter().any(|r| r.trim_start().starts_with("Read")) && self.denied(p, p)
    }
    /// Un chemin qu'une commande peut lire d'office. Un motif doit se terminer par des noms de fichiers ordinaires.
    fn legible(&self, at: &Path, a: &str, wild: bool) -> bool {
        if !self.stays(at, a) {
            return false;
        }
        let p = resolve(at, a);
        if !wild {
            return !self.denied(&p, at) && !shortcut(&p);
        }
        let (up, last) = a.rsplit_once('/').unwrap_or((".", a));
        let dir = resolve(at, up);
        // Un lien parmi les fichiers visés pourrait mener ailleurs.
        !up.contains(['*', '?', '[']) && !last.starts_with('.') && !a.contains('\\') && self.deny.iter().all(|r| !r.trim_start().starts_with("Read")) && std::fs::read_dir(&dir).is_ok_and(|l| l.flatten().all(|e| {
                // Un nom qui commence par « - » deviendrait une option.
                let n = e.file_name().to_string_lossy().to_lowercase();
                !n.starts_with('-') && !n.ends_with(".lnk") && e.metadata().is_ok_and(|m| !m.file_type().is_symlink() && !odd(&m))
            })) && !shortcut(&dir)
    }

    /// Une commande qui ne fait que lire, dans le projet.
    fn harmless(&self, at: &Path, p: &Part) -> bool {
        let (name, args, wild) = (p.v[0].as_str(), &p.v[1..], &p.wild[1..]);
        match name {
            "echo" | "true" | "false" => return !wild.contains(&true) && !args.iter().any(|a| a.starts_with('~')),
            // Quelques lignes d'un fichier : `sed -n 10,20p a`.
            "sed" => {
                let lines = |a: &str| a.strip_suffix('p').is_some_and(|n| n.split(',').count() < 3 && n.split(',').all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit())));
                return args.len() > 1 && args[0] == "-n" && lines(&args[1]) && !wild.contains(&true) && args[2..].iter().all(|a| !a.starts_with('-') && self.legible(at, a, false));
            }
            "date" if wild.contains(&true) => return false,
            "date" => return args.iter().all(|a| a.starts_with('+')) && args.len() < 2,
            "find" => return self.finds(at, args, wild),
            _ => {}
        }
        let private = self.deny.iter().any(|r| r.trim_start().starts_with("Read"));
        let mut full = name.to_owned();
        let (args, wild) = if name == "git" {
            let Some(sub) = args.first() else { return false };
            let rest = &args[1..];
            let only = |l: &[&str]| rest.iter().all(|a| l.contains(&a.as_str()));
            let ok = match sub.as_str() {
                "status" | "log" | "diff" | "show" | "blame" | "rev-parse" | "ls-files" | "describe" | "shortlog" | "grep" => true,
                "branch" => only(&["-a", "-r", "-v", "-vv", "--list", "--show-current", "--all"]),
                "remote" => only(&["-v"]),
                "tag" => only(&["-l", "--list"]),
                "stash" => rest == ["list"],
                _ => false,
            };
            // L'historique contient aussi les fichiers interdits de lecture.
            if !ok || !tame(at) || !tame(&real(at)) || private && !matches!(sub.as_str(), "status" | "branch" | "remote" | "tag" | "stash" | "rev-parse" | "ls-files" | "describe") {
                return false;
            }
            full = format!("git {sub}");
            (rest, &wild[1..])
        } else {
            (args, wild)
        };
        let Some((given, plain)) = read_args(&full, args) else { return false };
        // Un motif peut devenir une option, si un fichier porte le nom d'une option : seulement là où aucune n'est dangereuse.
        let any = wild.iter().any(|w| *w);
        if any && !["ls", "cat", "head", "tail", "wc", "stat", "du", "grep", "egrep", "fgrep"].contains(&name) || wild.iter().enumerate().any(|(i, w)| *w && !plain.contains(&i)) {
            return false;
        }
        let has = |l: &[&str]| given.iter().any(|g| l.contains(&g.as_str()));
        let looks_in = matches!(full.as_str(), "grep" | "egrep" | "fgrep" | "rg" | "git grep");
        // Le premier mot d'une recherche est ce qu'on cherche, pas un fichier.
        let skip = (looks_in && !has(&["e", "regexp", "files"])) as usize;
        let paths = &plain[skip.min(plain.len())..];
        // Un motif à la place du texte cherché deviendrait des noms de fichiers, jamais vérifiés.
        if wild.iter().enumerate().any(|(i, w)| *w && !paths.contains(&i)) {
            return false;
        }
        // Comparer deux dossiers ouvre tout ce qu'ils contiennent, liens compris.
        if name == "diff" && paths.iter().any(|i| resolve(at, &args[*i]).is_dir()) {
            return false;
        }
        match name {
            "basename" | "dirname" | "which" | "tr" | "seq" | "whoami" | "uname" | "pwd" => return !any,
            // Son second nom est un fichier à écrire.
            "uniq" => return plain.is_empty(),
            _ => {}
        }
        // Chercher dans tout un dossier ouvrirait aussi les fichiers interdits.
        if looks_in && private && (paths.is_empty() && (name == "rg" || has(&["r", "recursive"])) || paths.iter().any(|i| resolve(at, &args[*i]).is_dir())) {
            return false;
        }
        paths.iter().all(|i| args[*i] == "-" || self.legible(at, &args[*i], wild[*i]))
    }
    fn finds(&self, at: &Path, args: &[String], wild: &[bool]) -> bool {
        let n = args.iter().position(|a| a.starts_with(['-', '!', '('])).unwrap_or(args.len());
        if wild.iter().any(|w| *w) || !args[..n].iter().all(|a| self.legible(at, a, false)) {
            return false;
        }
        let mut it = args[n..].iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "-name" | "-iname" | "-path" | "-ipath" | "-regex" | "-iregex" | "-type" | "-size" | "-mtime" | "-mmin" | "-maxdepth" | "-mindepth" => {
                    if it.next().is_none() {
                        return false;
                    }
                }
                "!" | "(" | ")" | "-not" | "-o" | "-or" | "-a" | "-and" | "-print" | "-print0" | "-empty" | "-prune" | "-ls" => {}
                _ => return false,
            }
        }
        true
    }

    fn shell_rule(rule: &str, cmd: &str) -> bool {
        if let Some(p) = rule.strip_suffix(":*").or(rule.strip_suffix(" *"))
            && !p.contains('*')
        {
            return cmd == p || cmd.strip_prefix(p).is_some_and(|r| r.starts_with(' '));
        }
        if !rule.contains('*') {
            return rule == cmd;
        }
        let r = rule.split('*').map(regex::escape).collect::<Vec<_>>().join(".*");
        Regex::new(&format!("(?s)^{r}$")).is_ok_and(|r| r.is_match(cmd))
    }
    /// `grant` : la règle donne un droit. Sans chemin précis, elle ne vaut alors que dans le projet.
    fn hits(&self, rule: &str, tool: &str, t: &Touch, cwd: &Path, grant: bool) -> bool {
        let (name, spec) = match rule.split_once('(') {
            Some((n, s)) => (n.trim(), Some(s.trim_end().strip_suffix(')').unwrap_or(s))),
            None => (rule.trim(), None),
        };
        // Une règle « Edit » vaut pour tout ce qui écrit, « Read » pour tout ce qui lit.
        let family = match t {
            Touch::Edit(_) => name == "Edit" || name == "Write",
            Touch::Read(_) => name == "Read",
            Touch::Mcp(full) => return spec.is_none() && (name == full || name == "mcp__*" || full.strip_prefix(name.trim_end_matches('*').trim_end_matches("__")).is_some_and(|r| r.starts_with("__") && name.starts_with("mcp__"))),
            _ => false,
        };
        if name != tool && !family {
            return false;
        }
        let Some(spec) = spec.map(str::trim).filter(|s| !s.is_empty() && *s != "*") else {
            return match t {
                Touch::Read(p) | Touch::Edit(p) if grant => self.inside(p),
                _ => true,
            };
        };
        match t {
            Touch::Shell(c) => Self::shell_rule(spec, c),
            Touch::Net(url) => spec.strip_prefix("domain:").is_some_and(|d| {
                let h = host(url);
                h == d.trim_start_matches("*.") || h.ends_with(&format!(".{}", d.trim_start_matches("*.")))
            }),
            Touch::Read(p) | Touch::Edit(p) => {
                // Une règle part du dossier du projet, où que l'outil se trouve.
                let root = self.roots.first().map_or(cwd, |r| r.as_path());
                let spec = if spec.starts_with("//") { &spec[1..] } else { spec.trim_start_matches("./") };
                let text = |p: PathBuf| p.to_string_lossy().replace('\\', "/");
                let named = if spec.contains(['/', '\\']) { None } else { glob(&format!("**/{spec}")) };
                let under = |base: &Path| {
                    let full = text(resolve(base, spec));
                    [glob(&full), glob(&(full + "/**"))].into_iter().flatten()
                };
                let mut any: Vec<Regex> = under(root).collect();
                if grant {
                    // Un accord vaut pour l'endroit où l'on arrive vraiment, liens suivis.
                    any.extend(under(&real(root)));
                    let to = text(real(p));
                    return any.iter().any(|g| g.is_match(&to)) || named.is_some_and(|g| g.is_match(&to)) && self.inside(p);
                }
                any.extend(named);
                let typed = if p.is_relative() { resolve(root, &p.to_string_lossy()) } else { p.clone() };
                [real(p), typed].map(text).iter().any(|a| any.iter().any(|g| g.is_match(a)))
            }
            _ => false,
        }
    }
    /// La règle vise-t-elle cet appel, ou une partie de la commande ?
    pub fn matches(rule: &str, tool: &str, t: &Touch, cwd: &Path) -> bool {
        let me = Rules { roots: vec![cwd.into()], ..Default::default() };
        match t {
            Touch::Shell(c) => std::iter::once(c.clone()).chain(loose(c)).any(|c| me.hits(rule, tool, &Touch::Shell(c), cwd, false)),
            t => me.hits(rule, tool, t, cwd, false),
        }
    }
    fn noted(&self, p: &Path) -> bool {
        self.memory.as_ref().is_some_and(|m| within(&real(p), &real(m)) && within(p, m) && (p.is_dir() || p.extension().is_some_and(|e| e == "md")))
    }
    fn any(&self, list: &[String], tool: &str, t: &Touch, cwd: &Path, grant: bool) -> bool {
        list.iter().any(|r| self.hits(r, tool, t, cwd, grant))
    }

    pub fn judge(&self, mode: Mode, tool: &str, t: &Touch, cwd: &Path) -> Verdict {
        let parts = match t {
            Touch::Shell(c) if tool == "PowerShell" => split_ps(c),
            Touch::Shell(c) => split(c),
            _ => None,
        };
        // Interdit et « toujours demander » : cherchés jusque dans les commandes compliquées.
        let pieces: Vec<Touch> = match t {
            Touch::Shell(c) => std::iter::once(c.clone()).chain(loose(c)).chain(parts.iter().flatten().map(|p| p.v.join(" "))).map(Touch::Shell).collect(),
            t => vec![t.clone()],
        };
        // Modifier un fichier interdit de lecture en montrerait le contenu.
        let secret = matches!(t, Touch::Edit(p) if self.denied(p, cwd));
        let secret = secret || matches!(t, Touch::Shell(c) if self.exposes(c, parts.as_deref(), cwd));
        if secret || pieces.iter().any(|p| self.any(&self.deny, tool, p, cwd, false)) {
            return Verdict::No("interdit par tes réglages".into());
        }
        let must = pieces.iter().any(|p| self.any(&self.ask, tool, p, cwd, false));
        if mode == Mode::Plan && matches!(t, Touch::Edit(_)) {
            return Verdict::No("mode plan : rien n'est modifié avant que le plan soit accepté. Présente-le avec ExitPlanMode".into());
        }
        if mode == Mode::Free && !must {
            return Verdict::Yes;
        }
        // Une commande permise d'avance peut modifier : pendant un plan, elle demande.
        let none = vec![];
        let allow = if mode == Mode::Plan && matches!(t, Touch::Shell(_) | Touch::Mcp(_)) { &none } else { &self.allow };
        match t {
            Touch::Nothing => Verdict::Yes,
            _ if must => Verdict::Ask(None),
            // Demander si ce chemin existe suffirait à s'annoncer à l'autre machine.
            Touch::Read(p) | Touch::Edit(p) if remote(p) => Verdict::Ask(None),
            Touch::Read(p) => {
                if self.inside(p) || self.noted(p) || self.any(allow, tool, t, cwd, true) {
                    return Verdict::Yes;
                }
                let p = &real(p);
                let up = if p.is_dir() { p.as_path() } else { p.parent().unwrap_or(p) };
                Verdict::Ask((up.components().count() > 2).then(|| format!("Read({}/**)", up.to_string_lossy().replace('\\', "/"))))
            }
            Touch::Edit(p) => {
                if self.noted(p) {
                    return Verdict::Yes;
                }
                let (inside, guarded) = (self.inside(p), guarded(p) || guarded(&real(p)));
                if !guarded && (matches!(mode, Mode::Edits | Mode::Auto) && inside || self.any(allow, tool, t, cwd, true)) {
                    return Verdict::Yes;
                }
                // « edits » : passer en mode modifications automatiques.
                Verdict::Ask((inside && !guarded).then(|| "edits".into()))
            }
            Touch::Shell(c) => {
                if self.any(allow, tool, t, cwd, true) && (parts.as_ref().is_some_and(|p| p.len() == 1) || allow.iter().any(|r| r == tool || *r == format!("{tool}({c})"))) {
                    return Verdict::Yes;
                }
                let Some(parts) = parts else { return Verdict::Ask(None) };
                // Les programmes voient le vrai dossier, pas le lien par lequel on y est arrivé.
                let mut at = real(cwd);
                let mut left = vec![];
                // Une commande Git n'est lancée d'office qu'avec ses précautions, qui valent pour toute la ligne.
                let calm = tool == "Bash" && self.git_reads(&parts, &at);
                // Un « cd » n'est suivi que tout au début, vers un dossier qui existe, et jamais avec une tâche de fond :
                // ailleurs, il peut échouer ou ne pas valoir pour la suite.
                let mut moving = !parts.iter().any(|p| p.then == "&");
                for p in &parts {
                    let line = p.v.join(" ");
                    if tool == "Bash" && p.v[0] == "cd" {
                        let to = p.v.get(1).map(|a| resolve(&at, a));
                        if moving && p.v.len() == 2 && !p.wild[1] && !p.v[1].starts_with('-') && matches!(p.then, "&&" | "") && self.stays(&at, &p.v[1]) && to.as_ref().is_some_and(|t| t.is_dir() && same(&real(t), t)) {
                            at = real(&to.unwrap());
                        } else {
                            return Verdict::Ask(None);
                        }
                        continue;
                    }
                    moving = false;
                    let ok = tool == "Bash" && (calm || p.v[0] != "git") && self.harmless(&at, p) || tool == "PowerShell" && self.looks(cwd, &p.v) || self.any(allow, tool, &Touch::Shell(line), cwd, true) || tool == "Bash" && matches!(mode, Mode::Edits | Mode::Auto) && self.makes(&at, p);
                    if !ok {
                        left.push(&p.v);
                    }
                }
                match left.as_slice() {
                    [] => Verdict::Yes,
                    _ if mode == Mode::Plan => Verdict::Ask(None),
                    [v] => Verdict::Ask(offer(v).map(|r| format!("{tool}({r})"))),
                    _ => Verdict::Ask(None),
                }
            }
            Touch::Net(u) => {
                if self.any(allow, tool, t, cwd, true) {
                    return Verdict::Yes;
                }
                let h = host(u);
                // Pas de règle durable pour une machine d'ici, ni pour une adresse qu'on ne sait pas lire.
                let public = h.contains('.') && !h.starts_with('[') && !h.chars().all(|c| c.is_ascii_digit() || c == '.') && !h.ends_with(".local") && !h.ends_with(".localhost");
                Verdict::Ask(if tool == "WebSearch" { Some(tool.into()) } else { public.then(|| format!("{tool}(domain:{h})")) })
            }
            Touch::Mcp(n) => {
                if self.any(allow, tool, t, cwd, true) { Verdict::Yes } else { Verdict::Ask(Some(n.clone())) }
            }
        }
    }
    /// Créer un dossier ou un fichier vide, quand les modifications sont acceptées.
    fn makes(&self, at: &Path, p: &Part) -> bool {
        let args = match p.v[0].as_str() {
            "mkdir" => p.v[1..].strip_prefix(&["-p".to_owned()]).unwrap_or(&p.v[1..]),
            "touch" => &p.v[1..],
            _ => return false,
        };
        !args.is_empty() && !p.wild.iter().any(|w| *w) && args.iter().all(|a| !a.starts_with('-') && self.stays(at, a) && !guarded(&resolve(at, a)) && !guarded(&real(&resolve(at, a))))
    }
    /// Toutes les commandes Git de la ligne ne font-elles que lire ?
    fn git_reads(&self, parts: &[Part], at: &Path) -> bool {
        let at = parts.iter().take_while(|p| p.v[0] == "cd" && p.v.len() == 2).fold(at.to_path_buf(), |at, p| real(&resolve(&at, &p.v[1])));
        parts.iter().filter(|p| p.v[0] == "git").all(|p| self.harmless(&at, p))
    }
    /// Faut-il lancer cette ligne avec les précautions de `CALM` ?
    pub fn careful(&self, tool: &str, cmd: &str, cwd: &Path) -> bool {
        tool == "Bash" && split(cmd).is_some_and(|l| l.iter().any(|p| p.v[0] == "git") && self.git_reads(&l, &real(cwd)))
    }
    /// Les commandes PowerShell qui ne font que lire.
    fn looks(&self, cwd: &Path, v: &[String]) -> bool {
        const LOOK: [&str; 11] = ["get-childitem", "get-content", "get-location", "ls", "dir", "cat", "type", "pwd", "select-string", "gci", "gc"];
        const WITH: [&str; 13] = ["-recurse", "-force", "-name", "-file", "-directory", "-raw", "-list", "-casesensitive", "-simplematch", "-totalcount", "-tail", "-depth", "-path"];
        const TEXT: [&str; 4] = ["-filter", "-include", "-exclude", "-pattern"];
        if !LOOK.contains(&v[0].to_lowercase().as_str()) || self.deny.iter().any(|r| r.trim_start().starts_with("Read")) {
            return false;
        }
        let mut it = v[1..].iter();
        while let Some(a) = it.next() {
            let low = a.to_lowercase();
            if TEXT.contains(&low.as_str()) {
                if it.next().is_none_or(|x| x.starts_with('-')) {
                    return false;
                }
            } else if !WITH.contains(&low.as_str()) && (a.starts_with(['-', '/', '\\']) || a.contains(['*', '?', '[', ':']) || !self.stays(cwd, a)) {
                return false;
            }
        }
        true
    }
}
/// Une skill peut prêter des droits précis, jamais tout un terminal : il faut au moins un nom de commande.
pub fn narrow(rule: &str) -> bool {
    let (n, s) = rule.split_once('(').unwrap_or((rule, ""));
    if !matches!(n.trim(), "Bash" | "PowerShell") {
        // Un chemin prêté reste dans le projet.
        return !matches!(n.trim(), "Read" | "Edit" | "Write") || !(s.trim_start().starts_with(['/', '~', '\\']) || s.contains("..") || s.contains(':'));
    }
    let first = s.trim_start().split([' ', ':', ')']).next().unwrap_or("");
    if first.is_empty() || !first.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        return false;
    }
    let v: Vec<String> = s.split([' ', ':', '*', ')']).filter(|w| !w.is_empty()).map(str::to_owned).collect();
    // « python * » ou « npm * » laisserait lancer n'importe quel programme.
    let name = first.trim_end_matches(".exe");
    let open = s.contains('*') && (RUNS.contains(&name) || launches(&v) || v.len() < 2 && ["npm", "pnpm", "yarn", "cargo", "go", "dotnet", "gh", "kubectl", "pip", "pip3"].contains(&name));
    !open && offer(&v).is_some()
}
/// Des programmes qui exécutent ce qu'on leur donne : seule la commande exacte peut être permise.
const RUNS: [&str; 32] = ["python", "python3", "py", "node", "deno", "bun", "bunx", "tsx", "ts-node", "ruby", "perl", "php", "lua", "Rscript", "java", "npx", "uvx", "uv", "pipx", "make", "just", "gradle", "gradlew", "mvn", "ant", "awk", "gawk", "sed", "curl", "wget", "find", "rg"];
/// `npm exec`, `go run`… : la suite est un programme à lancer.
fn launches(v: &[String]) -> bool {
    v.get(1).is_some_and(|a| ["exec", "dlx", "x"].contains(&a.as_str()) || v[0] == "go" && ["run", "generate", "tool"].contains(&a.as_str()) || v[0] == "gh" && ["api", "extension", "alias"].contains(&a.as_str()))
}
/// Des fichiers qui décident de ce que font d'autres programmes : on demande même en acceptant les modifications.
fn guarded(p: &Path) -> bool {
    let l: Vec<_> = p.components().collect();
    l.iter().enumerate().any(|(i, c)| {
        // Une copie de travail faite par `--worktree` est un projet comme un autre ; ses propres dossiers restent gardés.
        if c.as_os_str() == ".cstudio" && l.get(i + 1).is_some_and(|n| n.as_os_str() == "worktrees") && l.len() > i + 3 {
            return false;
        }
        let c = c.as_os_str().to_string_lossy().to_lowercase();
        // Windows ignore les points et espaces finaux, et « :flux » désigne le même fichier.
        let c = c.split(':').next().unwrap_or("").trim_end_matches(['.', ' ']);
        [".git", ".cstudio", ".claude", ".vscode", ".idea", ".husky", ".cargo", ".ssh", ".mcp.json", ".gitconfig", ".gitmodules", ".bashrc", ".bash_profile", ".zshrc", ".zprofile", ".profile", ".npmrc", ".envrc"].contains(&c) || c.starts_with("git~")
    })
}
/// La règle à proposer pour ne plus demander.
fn offer(v: &[String]) -> Option<String> {
    let name = v[0].as_str();
    // Ces commandes en lancent d'autres, ou détruisent : une règle générale ouvrirait tout.
    const NEVER: [&str; 56] = ["timeout", "nice", "ionice", "stdbuf", "setsid", "time", "watch", "start", "wsl", "busybox", "docker", "podman", "tar", "script", "osascript", "cscript", "wscript", "mshta", "rundll32", "regsvr32", "msiexec", "reg", "schtasks", "sc", "net", "certutil", "rm", "rmdir", "del", "sudo", "su", "doas", "bash", "sh", "zsh", "eval", "exec", "xargs", "env", "nohup", "source", ".", "command", "dd", "mkfs", "shutdown", "reboot", "kill", "pkill", "taskkill", "powershell", "pwsh", "cmd", "chmod", "chown", "ssh"];
    if NEVER.contains(&name.trim_end_matches(".exe")) || name == "git" && v.get(1).is_none_or(|a| a == "config" || a.starts_with('-')) || v.iter().any(|a| a.contains('*')) {
        return None;
    }
    let word = |a: &String| a.chars().all(|c| c.is_ascii_alphanumeric() || "-_:".contains(c)) && !a.starts_with('-');
    if RUNS.contains(&name.trim_end_matches(".exe")) || launches(v) || v.iter().any(|a| a.contains(' ')) && !v.get(1).is_some_and(word) {
        return (!v.iter().any(|a| a.contains([' ', '(', ')']))).then(|| v.join(" "));
    }
    Some(match v.get(1) {
        Some(a) if word(a) => format!("{name} {a} *"),
        Some(_) => return None,
        None => name.into(),
    })
}
pub fn host(url: &str) -> String {
    let r = url.split_once("://").map_or("", |x| x.1);
    let r = r.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let r = r.rsplit('@').next().unwrap_or("");
    if r.starts_with('[') { r.split(']').next().unwrap_or("").to_owned() + "]" } else { r.split(':').next().unwrap_or("").to_lowercase() }
}
/// Ce que touche l'appel `args` de l'outil `tool`.
pub fn touch(tool: &str, args: &Value, cwd: &Path) -> Touch {
    let t = |k: &str| args[k].as_str().unwrap_or("");
    match tool {
        "Read" | "LSP" => Touch::Read(resolve(cwd, t("file_path"))),
        "Glob" | "Grep" => Touch::Read(resolve(cwd, t("path"))),
        "Edit" | "Write" => Touch::Edit(resolve(cwd, t("file_path"))),
        "NotebookEdit" => Touch::Edit(resolve(cwd, t("notebook_path"))),
        "Bash" | "PowerShell" => Touch::Shell(t("command").into()),
        "WebFetch" => Touch::Net(t("url").into()),
        "WebSearch" => Touch::Net(String::new()),
        t if t.starts_with("mcp__") => Touch::Mcp(t.into()),
        _ => Touch::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> (Rules, PathBuf) {
        let d = std::env::temp_dir().join("cscode-perm");
        std::fs::create_dir_all(d.join("src")).unwrap();
        (Rules { roots: vec![d.clone()], ..Default::default() }, d)
    }
    fn sh(r: &Rules, d: &Path, m: Mode, c: &str) -> Verdict {
        r.judge(m, "Bash", &Touch::Shell(c.into()), d)
    }

    #[test]
    fn grave_commands() {
        for c in ["npm test", "cargo build --release", "python -m pytest -q", "python main.py", "node app.js", "git status", "git diff HEAD~1", "make", "npm run build 2>&1", "py -3 main.py", "cargo test && cargo clippy", "go test ./...", "ls src | wc -l"] {
            assert!(!grave(c), "{c}");
            assert_eq!(ordinary(c), !c.starts_with("git"), "{c}");
        }
        for c in ["rm -rf x", "/bin/rm x", "RM.exe x", "npm test && rm x", "git push", "git -C x push", "git reset --hard", "npm publish", "npm i x", "npx x", "pip install x", "pip3 install x", "python -m pip install x", "python -c 'x'", "python3.12 -c 'x'", "node -e x", "node --eval=x", "find . -delete", "curl x", "echo x > ../y", "cat .env", "cat ~/.ssh/id", "echo $(x)", "Remove-Item x", "powershell -enc x", "echo a | sh", "x; shutdown /s", "taskkill /im x", "open https://x.y", "'r''m' x; del y", "awk 'BEGIN{system(\"x\")}'", "sed -i s/a/b/ f", "docker run x"] {
            assert!(grave(c), "{c}");
        }
        for c in ["cp a.py .git/hooks/pre-commit", "tee x", "patch -p1", "make install", "npm run deploy", "./x.sh", "FOO=1 npm test", "python -cimport", "python", "cd .. && make", "cat /etc/hosts", "cat C:/x", "python ../x.py", "node -r x a.js", "unknown", "npm x", "go generate", "cat .husky/x", "npm test && truc", "cargo --config a run", "\"rm\" x", "head ~/x"] {
            assert!(!ordinary(c), "{c}");
        }
    }
    #[test]
    fn reading_commands_pass_and_nothing_else() {
        let (r, d) = rules();
        for c in ["ls -la", "cat src/a.rs | head -20", "git status && git diff HEAD~1", "grep -rn \"a b\" src 2>/dev/null", "cd src && ls", "find . -name '*.rs' 2>&1 | wc -l", "echo 'a $b'",
            "grep -rn '/api/x' src", "cat src/*.rs | wc -l", "head -20 a", "head -n 20 a", "sort -k2 -t , a | uniq -c", "git log --oneline -5", "git show HEAD:a.rs", "rg -n --type rust 'fn x' src", "cut -d/ -f2 a", "cd src && grep -A3 x b.rs", "diff -u a b", "ls -la src/", "sed -n 1,20p a", "sed -n '5p' a", "which -a git", "git status -uno", "git grep '/api/x' src"] {
            assert_eq!(sh(&r, &d, Mode::Normal, c), Verdict::Yes, "{c}");
        }
        for c in [
            "ls $(rm x)", "ls `rm x`", "ls; rm x", "ls\nrm x", "cat a > b", "cat a >> b", "ls >/dev/nullx", "cat ~/.ssh/id_rsa", "cat ../../x", "cat /etc/passwd", "ls \"$HOME\"", "git -c core.pager=x log", "git log --output=x", "git diff --output x", "git branch -D x",
            "find . -delete", "find . -exec rm {} +", "sort -o x y", "uniq a b", "rg --pre=sh x", "A=1 ls", "ls & rm x", "ls || rm x", "cat <(rm x)", "git push", "grep -f../../x a", "cd .. && cat x", "cat //srv/x", "if true; then rm x; fi", "l\\s; rm x", "cat a # b", "sort --outp=x y", "ls |& tee x",
            // Trouvés en relisant : options abrégées ou groupées, second fichier de uniq, « cd » qui n'a pas lieu, motifs, « ~nom ».
            "git grep '--open=curl x|sh;' foo", "git grep '-nOtouch x;' foo", "echo x | uniq - .git/config", "uniq - x", "cd absent; cat ../x", "cd src | cat ../x", "cd src & cat ../x", "cd src; cat a", "cd src && ls & cat ../x", "ls && cd src && ls", "cd absent && ls",
            "cat ~Prince/.ssh/id_rsa", "cat .gi?/config", "cat .?/x", "sort *", "uniq *", "cat a=~/x", "grep -e x ../y", "grep -ie x ../y", "grep x ../y", "grep -r x /", "find ../x", "find . -fprintf x y", "find -L .", "cat /\\\\evil/x", "head --lines", "tail -f a", "git diff --no-index a b", "git status --o=x", "file -C -m x", "tree -o x",
            "git grep '-GOtouch x;' foo", "git grep -O foo", "git grep --open foo", "git diff -m ../x a", "git diff -U ../x a", "git diff --pretty ../x a", "git diff --format ../x a", "git diff ../x a", "git diff -O../x", "git log --output=x", "git show --textconv", "git describe --dirty", "git status --ignore-submodules=none", "git diff --ext-diff", "git -C .. status", "git blame -n ../x", "rg --pre x y", "rg -z x", "rg -f ../x y",
            "echo x >&1\u{a0}z", "\u{a0}ls", "ls\u{a0}x", "ls \u{2003}x", "grep -v ../src/* a", "grep -v /c/Users/*/.ssh/* a", "egrep * a", "git grep * a", "echo ../*", "echo //h/x/*", "echo ~root", "true *",
            "cat src/../../x", "cat src/../a", "cat /dev/clipboard", "cat /etc/passwd", "uniq \"1\">/dev/null \"2\">/dev/null", "echo x 3>/dev/null", "uniq \\2>/dev/null", "diff -N . src", "diff src src",
            "sed -n 1,2w a", "sed -n 1p -i a", "sed -n '1,2p;w x' a", "sed 1p a", "sed -n 1,2p ../a", "sed -i 1p a",
        ] {
            assert!(matches!(sh(&r, &d, Mode::Normal, c), Verdict::Ask(_)), "{c}");
        }
    }

    #[test]
    fn a_prepared_repository_runs_nothing() {
        let (mut r, d) = rules();
        let d = d.with_file_name(format!("cscode-perm-git-{}", std::process::id()));
        for n in [".git/hooks", ".git/objects/info", ".git/refs", "sous"] {
            std::fs::create_dir_all(d.join(n)).unwrap();
        }
        r.roots = vec![d.clone()];
        let conf = |t: &str| std::fs::write(d.join(".git/config"), t).unwrap();
        std::fs::write(d.join(".git/HEAD"), "ref: refs/heads/main").unwrap();
        let ok = || sh(&r, &d, Mode::Normal, "git status") == Verdict::Yes;
        conf("[core]\n\tbare = false\n[remote \"origin\"]\n\turl = https://x/y\n\tfetch = +refs/*\n[branch \"main\"]\n\tremote = origin\n");
        assert!(ok());
        for bad in ["[core]\n fsmonitor = \"x #\"", "[core] fsmonitor = x", "[diff]\nexternal = x", "[filter \"a\"]\nclean = x", "[include]\npath = x", "[core]\nworktree = ..", "[diff \"a\"]\ntextconv = x", "[CORE]\nFsMonitor=x"] {
            conf(bad);
            assert!(!ok(), "{bad}");
        }
        conf("");
        assert!(ok());
        conf("[core]\n\thooksPath = .husky\n[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n[lfs]\n\trepositoryformatversion = 0\n");
        assert!(ok());
        for bad in ["[diff] external = x #]", "[diff \"a]\nexternal=x", "[lfs \"extension.x\"]\nclean = x", "[filter \"lfs\"]\nclean = x", "[filter \"autre\"]\nclean = git-lfs clean -- %f", "[remote \"o\"]\nuploadpack = x", "[extensions]\nworktreeConfig = true"] {
            conf(bad);
            assert!(!ok(), "{bad}");
        }
        conf("");
        for n in ["commondir", "config.worktree", "objects/info/alternates"] {
            std::fs::write(d.join(".git").join(n), "x").unwrap();
            assert!(!ok(), "{n}");
            std::fs::remove_file(d.join(".git").join(n)).unwrap();
        }
        assert!(ok() && sh(&r, &d, Mode::Normal, "cd sous && git diff") == Verdict::Yes);
        // Les précautions valent pour toute la ligne ; à côté d'une commande qui écrit, on demande.
        assert!(r.careful("Bash", "cd sous && git diff && x", &d) && !r.careful("Bash", "git add a && git status", &d) && !r.careful("Bash", "ls", &d));
        r.allow = vec!["Bash(git add *)".into()];
        assert_eq!(sh(&r, &d, Mode::Normal, "git add a"), Verdict::Yes);
        assert!(matches!(sh(&r, &d, Mode::Normal, "git add a && git status"), Verdict::Ask(_)));
        // Un dépôt incomplet, que Git ignorerait.
        std::fs::create_dir_all(d.join("sous/.git")).unwrap();
        std::fs::write(d.join("sous/.git/HEAD"), "ref: refs/heads/x").unwrap();
        std::fs::write(d.join("sous/.git/config"), "").unwrap();
        assert!(matches!(sh(&r, &d, Mode::Normal, "cd sous && git diff"), Verdict::Ask(_)));
        // Un dépôt « nu » rangé dans un dossier ordinaire.
        std::fs::create_dir_all(d.join("nid/objects")).unwrap();
        std::fs::write(d.join("nid/HEAD"), "").unwrap();
        assert!(matches!(sh(&r, &d, Mode::Normal, "cd nid && git status"), Verdict::Ask(_)));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn powershell_has_its_own_rules() {
        let (r, d) = rules();
        let ps = |c: &str| r.judge(Mode::Normal, "PowerShell", &Touch::Shell(c.into()), &d);
        for c in ["ls", "Get-ChildItem -Recurse -Filter *.rs", "cat src\\a.rs", "Get-Content 'a b.txt' -Tail 5", "Select-String -Pattern 'fn x' -Path src/a.rs"] {
            assert_eq!(ps(c), Verdict::Yes, "{c}");
        }
        for c in ["ls .\\;calc", "cat ..\\..\\secret.txt", "cat “a”;calc", "ls\u{a0}..\\x", "ls –Path ..", "cat $env:x", "cat Env:x", "cat a,..\\b", "ls | rm", "& calc", "ls -OutVariable x", "cat \\\\srv\\x", "cat /x", "cat ~\\x", "ls `\n..", "cat 'a''b'", "ls > x", "cat *", "ls (calc)"] {
            assert!(matches!(ps(c), Verdict::Ask(_)), "{c}");
        }
    }

    #[test]
    fn rules_hold_their_promise() {
        let (mut r, d) = rules();
        r.deny = vec!["Read(.env)".into(), "Read(config/secret.json)".into()];
        std::fs::write(d.join("a"), "").unwrap();
        for c in ["cat .env", "cat src/.env", "grep -rn x .", "cat *", "cd src && cat ../config/secret.json", "grep x .env"] {
            assert_ne!(sh(&r, &d, Mode::Normal, c), Verdict::Yes, "{c}");
        }
        assert_eq!(sh(&r, &d, Mode::Normal, "cat a"), Verdict::Yes);
        // Nommé par une commande de lecture, il est refusé, même en laissant tout passer.
        std::fs::write(d.join(".env"), "").unwrap();
        for c in ["cat .env", "cat './.env'", "cat src/.env", "cat .e*", "cd src && cat ../config/secret.json", "x=$(cat .env)", "node a.js < .env", "wc <.env", "git show HEAD:.env", "git diff -- .env", "/bin/cat .env", "sudo cat .env", "sed -n 1,2p .env", "if true; then head .env; fi", "cp .env b", "grep --file=.env x"] {
            assert!(matches!(sh(&r, &d, Mode::Free, c), Verdict::No(_)), "{c}");
        }
        assert!(matches!(r.judge(Mode::Free, "PowerShell", &Touch::Shell("Get-Content .\\.env".into()), &d), Verdict::No(_)));
        for c in ["git add .env", "echo .env >> .gitignore", "cat .env.exemple", "npm run env", "cat *", "git log --oneline"] {
            assert_eq!(sh(&r, &d, Mode::Free, c), Verdict::Yes, "{c}");
        }
        std::fs::remove_file(d.join(".env")).unwrap();
        assert!(r.hidden(&d.join("x/.env")) && !r.hidden(&d.join("x/env")));
        assert!(matches!(r.judge(Mode::Free, "Edit", &Touch::Edit(d.join(".env")), &d), Verdict::No(_)));
        r.deny.push("Bash(rm *)".into());
        for c in ["if true; then rm x; fi", "/bin/rm x", "X=1 rm x", "RM x", "\\rm x", "'rm' x", "rm.exe x", "ls && sudo rm x", "xargs rm x"] {
            assert!(matches!(sh(&r, &d, Mode::Free, c), Verdict::No(_)), "{c}");
        }
        let from = d.join("src");
        assert!(matches!(r.judge(Mode::Normal, "Read", &Touch::Read(d.join("config/secret.json")), &from), Verdict::No(_)));
        // Un droit sans chemin s'arrête au projet.
        r.allow = vec!["Edit".into(), "Read".into(), "Bash(npm test *)".into(), "mcp__a".into()];
        assert_eq!(r.judge(Mode::Normal, "Edit", &Touch::Edit(d.join("x")), &d), Verdict::Yes);
        assert!(matches!(r.judge(Mode::Normal, "Write", &Touch::Edit(d.join("../x")), &d), Verdict::Ask(_)));
        assert!(matches!(r.judge(Mode::Normal, "Read", &Touch::Read(d.join("../x")), &d), Verdict::Ask(_)));
        // Un plan ne lance pas ce qui était permis pour le travail.
        assert_eq!(sh(&r, &d, Mode::Normal, "npm test"), Verdict::Yes);
        assert!(matches!(sh(&r, &d, Mode::Plan, "npm test"), Verdict::Ask(_)));
        assert!(matches!(r.judge(Mode::Plan, "mcp__a__b", &Touch::Mcp("mcp__a__b".into()), &d), Verdict::Ask(_)));
        for u in ["exemple.com", "http://127.0.0.1:80/x", "http://localhost/", "http://[::1]/"] {
            assert_eq!(r.judge(Mode::Normal, "WebFetch", &Touch::Net(u.into()), &d), Verdict::Ask(None), "{u}");
        }
        if cfg!(windows) {
            for c in ["rg -l x C:..", "rg x C:../y", "cat C:a"] {
                assert_ne!(sh(&r, &d, Mode::Normal, c), Verdict::Yes, "{c}");
            }
        }
        for p in ["//srv/part/x", "\\\\?\\UNC\\srv\\x", "\\\\.\\pipe\\x", "/\\srv\\x"] {
            if cfg!(windows) {
                assert_eq!(r.judge(Mode::Normal, "Read", &touch("Read", &serde_json::json!({"file_path": p}), &d), &d), Verdict::Ask(None), "{p}");
            }
        }
        assert!(narrow("Read") && narrow("Bash(git status *)") && narrow("Bash(npm test:*)"));
        for w in ["Bash", "Bash(*)", "Bash(**)", "Bash (*)", "Bash(:*)", "Bash( * )", "Bash(g*)", "Bash(sh -c *)", "Bash(env *)", "PowerShell(?*)", "Bash(python *)", "Bash(python.exe *)", "Bash(node:*)", "Bash(perl *)", "Bash(python -c *)", "Bash(npm *)", "Bash(npm exec *)", "Bash(go run *)", "Bash(awk *)", "Bash(git *)", "Bash(git config *)", "Edit(C:/**)", "Read(~/x)", "Write(../x)", "Read(//c/x)"] {
            assert!(!narrow(w), "{w}");
        }
        for c in ["timeout 60 cargo test", "git config a b", "git -c a=b x", "docker run x", "tar xf a"] {
            assert_eq!(sh(&Rules { roots: r.roots.clone(), ..Default::default() }, &d, Mode::Normal, c), Verdict::Ask(None), "{c}");
        }
    }

    #[test]
    fn grants_end_where_the_project_ends() {
        let (mut r, _) = rules();
        for c in ["uniq &>/dev/null ls x", "uniq &>>/dev/null ls x", "ls&>/dev/null", "ls &> x"] {
            assert_eq!(sh(&r, &r.roots[0].clone(), Mode::Normal, c), Verdict::Ask(None), "{c}");
        }
        let up = std::env::temp_dir().join(format!("cscode-accord-{}", std::process::id()));
        let (d, out) = (up.join("projet"), up.join("dehors"));
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let link = d.join("src").join("lien");
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&out).output().unwrap().status.success());
        #[cfg(unix)]
        std::os::unix::fs::symlink(&out, &link).unwrap();
        r = Rules { roots: vec![d.clone()], allow: vec!["Edit(src/**)".into(), "Read(src/**)".into(), "Edit(LISEZ.md)".into()], ..Default::default() };
        let edit = |r: &Rules, p: PathBuf| r.judge(Mode::Normal, "Edit", &Touch::Edit(p), &d);
        assert_eq!(edit(&r, d.join("src/a.rs")), Verdict::Yes);
        assert_eq!(edit(&r, d.join("x/LISEZ.md")), Verdict::Yes);
        assert!(matches!(edit(&r, link.join("a.rs")), Verdict::Ask(_)));
        assert!(matches!(edit(&r, out.join("LISEZ.md")), Verdict::Ask(_)));
        assert!(matches!(r.judge(Mode::Normal, "Read", &Touch::Read(link.join("a")), &d), Verdict::Ask(_)));
        // Un projet ouvert par un lien garde ses droits ; un interdit tient par les deux chemins.
        let far = out.join("vrai");
        std::fs::create_dir_all(far.join("src")).unwrap();
        r.roots = vec![link.join("vrai")];
        assert_eq!(edit(&r, link.join("vrai/src/a.rs")), Verdict::Yes);
        r.roots = vec![d.clone()];
        r.deny = vec!["Read(src/lien/**)".into()];
        assert!(matches!(r.judge(Mode::Free, "Read", &Touch::Read(link.join("a")), &d), Verdict::No(_)));
        // Le lien d'abord : effacer le dossier ne doit pas passer au travers.
        let _ = std::fs::remove_dir(&link).or_else(|_| std::fs::remove_file(&link));
        std::fs::remove_dir_all(&up).unwrap();
    }

    #[test]
    fn rules_apply_to_every_part() {
        let (mut r, d) = rules();
        r.allow = vec!["Bash(cargo test *)".into(), "Bash(npm run:*)".into(), "WebFetch(domain:doc.rust-lang.org)".into(), "mcp__a".into(), "Edit(notes/**)".into()];
        r.deny = vec!["Bash(rm *)".into(), "Read(.env)".into()];
        assert_eq!(sh(&r, &d, Mode::Normal, "cargo test -p x && ls"), Verdict::Yes);
        assert!(matches!(sh(&r, &d, Mode::Normal, "cargo test; curl x"), Verdict::Ask(_)));
        assert!(matches!(sh(&r, &d, Mode::Normal, "cargo test $(curl x)"), Verdict::Ask(_)));
        assert!(matches!(sh(&r, &d, Mode::Normal, "cargo testing"), Verdict::Ask(_)));
        // L'interdit tient même en laissant tout passer, et même caché.
        for c in ["rm x", "ls; rm x", "echo $(rm x)", "true && rm  -rf x"] {
            assert!(matches!(sh(&r, &d, Mode::Free, c), Verdict::No(_)), "{c}");
        }
        assert_eq!(sh(&r, &d, Mode::Free, "curl x"), Verdict::Yes);
        let j = |tool: &str, t: Touch| r.judge(Mode::Normal, tool, &t, &d);
        assert_eq!(j("WebFetch", Touch::Net("https://doc.rust-lang.org/x".into())), Verdict::Yes);
        assert!(matches!(j("WebFetch", Touch::Net("https://doc.rust-lang.org@evil.com/".into())), Verdict::Ask(_)));
        assert!(matches!(j("WebFetch", Touch::Net("https://evil.com/doc.rust-lang.org".into())), Verdict::Ask(_)));
        assert_eq!(j("mcp__a__b", Touch::Mcp("mcp__a__b".into())), Verdict::Yes);
        assert!(matches!(j("mcp__ab__c", Touch::Mcp("mcp__ab__c".into())), Verdict::Ask(_)));
        assert_eq!(j("Edit", Touch::Edit(d.join("notes/x/y.md"))), Verdict::Yes);
        assert!(matches!(j("Read", Touch::Read(d.join("sub/.env"))), Verdict::No(_)));
    }

    #[test]
    fn edits_mode_keeps_its_limits() {
        let (r, d) = rules();
        let j = |m, p: PathBuf| r.judge(m, "Edit", &Touch::Edit(p), &d);
        assert_eq!(j(Mode::Edits, d.join("src/a.rs")), Verdict::Yes);
        assert_eq!(j(Mode::Normal, d.join("src/a.rs")), Verdict::Ask(Some("edits".into())));
        assert_eq!(j(Mode::Edits, d.join(".cstudio/worktrees/x/src/a.rs")), Verdict::Yes);
        for p in [".git/hooks/pre-commit", ".cstudio/settings.json", ".mcp.json", ".cstudio/worktrees/x", ".cstudio/worktrees/x/.git", ".cstudio/worktrees/x/.cstudio/settings.json", ".cstudio/hooks/worktrees/x/a"] {
            assert_eq!(j(Mode::Edits, d.join(p)), Verdict::Ask(None), "{p}");
        }
        assert_eq!(j(Mode::Edits, d.join("../x")), Verdict::Ask(None));
        assert!(matches!(j(Mode::Plan, d.join("a")), Verdict::No(_)));
        assert_eq!(sh(&r, &d, Mode::Edits, "mkdir -p src/x"), Verdict::Yes);
        for c in ["cp a .git/config", "cp a b", "mv a b", "mkdir .gi?/x", "mkdir --mode=x a", "touch .git/x", "touch ../x", "cp zz -t.git"] {
            assert!(matches!(sh(&r, &d, Mode::Edits, c), Verdict::Ask(_)), "{c}");
        }
        assert_eq!(sh(&r, &d, Mode::Normal, "cargo build --release"), Verdict::Ask(Some("Bash(cargo build *)".into())));
        assert_eq!(sh(&r, &d, Mode::Normal, "python calcul.py"), Verdict::Ask(Some("Bash(python calcul.py)".into())));
        assert_eq!(sh(&r, &d, Mode::Normal, "rm -rf x"), Verdict::Ask(None));
    }
}
