//! Coloration du code, assez juste pour lire vite : mots du langage, textes, nombres, commentaires, noms de fonctions.

use crate::style::{Line, PLAIN, Style, Theme};

struct Lang {
    keys: &'static str,
    kinds: &'static str,
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    quotes: &'static str,
    /// Textes sur plusieurs lignes.
    long: &'static [&'static str],
}
const RUST: Lang = Lang { keys: "as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return static struct super trait type unsafe use where while", kinds: "self Self true false None Some Ok Err u8 u16 u32 u64 u128 usize i8 i16 i32 i64 i128 isize f32 f64 bool char str String Vec Option Result Box Arc", line: &["//"], block: Some(("/*", "*/")), quotes: "\"", long: &[] };
const PYTHON: Lang = Lang { keys: "and as assert async await break class continue def del elif else except finally for from global if import in is lambda match nonlocal not or pass raise return try while with yield case", kinds: "True False None self cls int str float bool list dict set tuple print len range", line: &["#"], block: None, quotes: "\"'", long: &["\"\"\"", "'''"] };
const JS: Lang = Lang { keys: "abstract as async await break case catch class const continue debugger default delete do else enum export extends finally for from function get if implements import in instanceof interface let new of package private protected public readonly return set static super switch throw try type typeof var void while with yield", kinds: "true false null undefined this NaN Infinity string number boolean any unknown never object Array Object Promise Map Set console document window", line: &["//"], block: Some(("/*", "*/")), quotes: "\"'", long: &["`"] };
const C: Lang = Lang { keys: "abstract alignas auto break case catch chan class const constexpr continue default defer delete do else enum explicit extends extern final finally fn for foreach func fun go goto if implements import in inline instanceof interface internal let map match mutable namespace new operator override package private protected public range readonly return sealed select sizeof static struct super switch synchronized template throw throws trait try type typedef typename union using val var virtual volatile when where while yield", kinds: "true false null nullptr nil this self void int long short char float double bool boolean byte string String unsigned signed size_t uint32_t uint64_t int32_t int64_t error object", line: &["//"], block: Some(("/*", "*/")), quotes: "\"'", long: &["`"] };
const SHELL: Lang = Lang { keys: "if then else elif fi for while until do done case esac in function return local export set unset source alias exit param begin process end foreach switch try catch finally throw", kinds: "echo cd ls cat grep sed awk git npm cargo python node rm cp mv mkdir curl sudo true false", line: &["#"], block: None, quotes: "\"'", long: &[] };
const SQL: Lang = Lang { keys: "select from where insert into values update set delete create table drop alter add index view join left right inner outer full on as and or not null is in between like order by group having limit offset union all distinct case when then else end primary key foreign references default unique exists returning with begin commit rollback SELECT FROM WHERE INSERT INTO VALUES UPDATE SET DELETE CREATE TABLE DROP ALTER ADD INDEX VIEW JOIN LEFT RIGHT INNER OUTER FULL ON AS AND OR NOT NULL IS IN BETWEEN LIKE ORDER BY GROUP HAVING LIMIT OFFSET UNION ALL DISTINCT CASE WHEN THEN ELSE END PRIMARY KEY FOREIGN REFERENCES DEFAULT UNIQUE EXISTS RETURNING WITH BEGIN COMMIT ROLLBACK", kinds: "int integer text varchar boolean date timestamp serial INT INTEGER TEXT VARCHAR BOOLEAN DATE TIMESTAMP SERIAL", line: &["--"], block: Some(("/*", "*/")), quotes: "'\"", long: &[] };
const RUBY: Lang = Lang { keys: "alias and begin break case class def defined? do else elsif end ensure for if in module next not or redo rescue retry return super then undef unless until when while yield function local repeat", kinds: "true false nil self puts require attr_accessor print", line: &["#", "--"], block: None, quotes: "\"'", long: &[] };
const PHP: Lang = Lang { keys: "abstract and as break case catch class clone const continue declare default do echo else elseif empty enum extends final finally fn for foreach function global if implements include instanceof interface isset match namespace new or private protected public readonly require require_once return static switch throw trait try use var while yield", kinds: "true false null self parent this int string bool float array object void mixed", line: &["//", "#"], block: Some(("/*", "*/")), quotes: "\"'", long: &[] };
const DATA: Lang = Lang { keys: "", kinds: "true false null yes no on off", line: &["#", "//"], block: None, quotes: "\"'", long: &[] };
const CSS: Lang = Lang { keys: "@media @import @keyframes @font-face @supports !important", kinds: "auto none block flex grid inline absolute relative fixed sticky solid inherit initial", line: &[], block: Some(("/*", "*/")), quotes: "\"'", long: &[] };

fn lang(name: &str) -> Option<&'static Lang> {
    Some(match name.to_ascii_lowercase().as_str() {
        "rs" | "rust" => &RUST,
        "py" | "python" | "pyw" | "python3" => &PYTHON,
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "javascript" | "typescript" | "vue" | "svelte" => &JS,
        "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "c++" | "cs" | "csharp" | "java" | "go" | "golang" | "swift" | "kt" | "kts" | "kotlin" | "dart" | "scala" | "zig" | "glsl" | "hlsl" => &C,
        "sh" | "bash" | "zsh" | "shell" | "ps1" | "powershell" | "bat" | "cmd" | "console" | "dockerfile" | "makefile" => &SHELL,
        "sql" => &SQL,
        "rb" | "ruby" | "lua" => &RUBY,
        "php" => &PHP,
        "json" | "jsonc" | "yaml" | "yml" | "toml" | "ini" | "conf" | "cfg" | "env" => &DATA,
        "css" | "scss" | "less" => &CSS,
        _ => return None,
    })
}
/// Le langage d'un fichier, d'après son nom.
pub fn of_file(p: &str) -> &str {
    let name = p.rsplit(['/', '\\']).next().unwrap_or(p);
    name.rsplit_once('.').map_or(name, |x| x.1)
}

/// Un coloriste garde l'état entre deux lignes : commentaire ou texte commencé plus haut.
pub struct Painter {
    lang: Option<&'static Lang>,
    html: bool,
    until: Option<(&'static str, bool)>,
    /// Dans une balise : `<`, puis les attributs.
    tag: bool,
}
impl Painter {
    pub fn new(name: &str) -> Painter {
        let html = matches!(name.to_ascii_lowercase().as_str(), "html" | "htm" | "xml" | "svg" | "xaml" | "plist");
        Painter { lang: lang(name), html, until: None, tag: false }
    }

    pub fn line(&mut self, t: &str, th: &Theme, base: Style) -> Line {
        let paint = |c| Style { fg: Some(c), ..base };
        let mut out = Line::new();
        if self.html {
            return self.markup(t, th, base);
        }
        let Some(l) = self.lang else { return Line::of(t, base) };
        let c = th.code;
        let mut i = 0;
        while i < t.len() {
            let rest = &t[i..];
            if let Some((end, note)) = self.until {
                let n = rest.find(end).map(|n| n + end.len());
                out.push(&rest[..n.unwrap_or(rest.len())], paint(if note { c.note } else { c.text }));
                if n.is_some() {
                    self.until = None;
                }
                i += n.unwrap_or(rest.len());
                continue;
            }
            if let Some((a, b)) = l.block.filter(|b| rest.starts_with(b.0)) {
                self.until = Some((b, true));
                out.push(a, paint(c.note));
                i += a.len();
                continue;
            }
            // « # » n'ouvre un commentaire qu'en début de mot : $#, a#b et les couleurs n'en sont pas.
            let fresh = i == 0 || t[..i].ends_with([' ', '\t', ';', '(', ')', '{', '}', ',']);
            if l.line.iter().any(|m| rest.starts_with(m) && (fresh || *m == "//" && !t[..i].ends_with(':'))) {
                out.push(rest, paint(c.note));
                break;
            }
            if let Some(q) = l.long.iter().find(|q| rest.starts_with(**q)) {
                self.until = Some((q, false));
                out.push(*q, paint(c.text));
                i += q.len();
                continue;
            }
            let ch = rest.chars().next().unwrap_or(' ');
            if l.quotes.contains(ch) {
                let mut esc = false;
                let n = rest.char_indices().skip(1).find(|(_, x)| {
                    let end = *x == ch && !esc;
                    esc = *x == '\\' && !esc;
                    end
                });
                let n = n.map_or(rest.len(), |n| n.0 + ch.len_utf8());
                // En JSON et YAML, une clé se distingue d'une valeur.
                let key = std::ptr::eq(l, &DATA) && rest[n..].trim_start().starts_with(':');
                out.push(&rest[..n], paint(if key { c.kind } else { c.text }));
                i += n;
                continue;
            }
            if ch.is_ascii_digit() {
                let n = rest.find(|x: char| !(x.is_ascii_alphanumeric() || x == '.' || x == '_')).unwrap_or(rest.len());
                out.push(&rest[..n], paint(c.number));
                i += n;
                continue;
            }
            if ch.is_alphabetic() || "_@$!".contains(ch) {
                let n = rest.char_indices().skip(1).find(|(_, x)| !(x.is_alphanumeric() || *x == '_' || (*x == '-' && std::ptr::eq(l, &CSS)))).map_or(rest.len(), |x| x.0);
                let w = &rest[..n];
                let has = |list: &str| list.split(' ').any(|k| k == w);
                let after = &rest[n..];
                let st = if has(l.keys) {
                    paint(if matches!(w, "def" | "fn" | "func" | "function" | "class" | "struct" | "let" | "const" | "var" | "type" | "impl" | "enum") { c.kind } else { c.key })
                } else if has(l.kinds) {
                    paint(c.number)
                } else if after.starts_with('(') || after.starts_with("!(") {
                    paint(c.name)
                } else if (std::ptr::eq(l, &DATA) || std::ptr::eq(l, &CSS)) && after.trim_start().starts_with([':', '=']) {
                    paint(c.kind)
                } else {
                    base
                };
                out.push(w, st);
                i += n;
                continue;
            }
            out.push(ch, base);
            i += ch.len_utf8();
        }
        out
    }

    fn markup(&mut self, t: &str, th: &Theme, base: Style) -> Line {
        let c = th.code;
        let paint = |x| Style { fg: Some(x), ..base };
        let mut out = Line::new();
        let mut i = 0;
        while i < t.len() {
            let rest = &t[i..];
            if let Some((end, _)) = self.until {
                let n = rest.find(end).map(|n| n + end.len());
                out.push(&rest[..n.unwrap_or(rest.len())], paint(c.note));
                if n.is_some() {
                    self.until = None;
                }
                i += n.unwrap_or(rest.len());
            } else if rest.starts_with("<!--") {
                self.until = Some(("-->", true));
            } else if !self.tag {
                let n = rest.find('<').filter(|n| rest[n + 1..].starts_with(|c: char| c.is_alphabetic() || c == '/' || c == '!' || c == '?'));
                match n {
                    Some(n) => {
                        out.push(&rest[..n], base);
                        let name = &rest[n..];
                        let e = name.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(name.len());
                        out.push(&name[..e], paint(c.key));
                        self.tag = true;
                        i += n + e;
                    }
                    None => {
                        out.push(rest, base);
                        break;
                    }
                }
            } else if rest.starts_with('>') {
                out.push(">", paint(c.key));
                self.tag = false;
                i += 1;
            } else if let Some(q) = rest.chars().next().filter(|c| "\"'".contains(*c)) {
                let n = rest[1..].find(q).map_or(rest.len(), |n| n + 2);
                out.push(&rest[..n], paint(c.text));
                i += n;
            } else {
                let n = rest.find(['>', '"', '\'']).unwrap_or(rest.len());
                out.push(&rest[..n], paint(c.name));
                i += n;
            }
        }
        out
    }
}
/// Un bloc entier, sans fond.
pub fn paint(code: &str, name: &str, th: &Theme) -> Vec<Line> {
    let mut p = Painter::new(name);
    code.lines().map(|l| p.line(l, th, PLAIN)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::THEMES;

    #[test]
    fn nothing_is_lost_and_states_carry_over() {
        let th = &THEMES[0];
        let src = "/* a\nb */ let x = \"é\\\"\"; // fin\nfoo(1.5) 'c";
        for l in ["rs", "py", "js", "json", "html", "inconnu", "sh", "css", "sql"] {
            assert_eq!(paint(src, l, th).iter().map(Line::text).collect::<Vec<_>>().join("\n"), src, "{l}");
        }
        let v = paint(src, "rs", th);
        assert_eq!(v[1].spans[0].style.fg, Some(th.code.note));
        assert_eq!(v[2].spans[0].style.fg, Some(th.code.name));
        let h = "<a href=\"x\">b < c</a><!-- n\nn -->z";
        assert_eq!(paint(h, "html", th).iter().map(Line::text).collect::<Vec<_>>().join("\n"), h);
    }
}
