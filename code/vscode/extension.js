// CStudio Code dans VS Code. L'outil tourne dans un terminal ; cette extension lui dit, par un dossier privé de ce PC,
// ce qui est ouvert et sélectionné, et montre les modifications qu'il propose.
const vscode = require('vscode');
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

let term, dir, shown, timer;

function program() {
  const set = vscode.workspace.getConfiguration('cstudioCode').get('path');
  if (set) return set;
  try {
    const exe = JSON.parse(fs.readFileSync(path.join(__dirname, 'outil.json'), 'utf8')).exe;
    if (fs.existsSync(exe)) return exe;
  } catch {}
  return process.platform === 'win32' ? 'cscode.exe' : 'cscode';
}

// Écrit à côté puis renommé : l'outil ne lit jamais un fichier à moitié écrit.
function write(name, value) {
  if (!dir) return;
  try {
    const to = path.join(dir, name);
    fs.writeFileSync(to + '.tmp', JSON.stringify(value), { mode: 0o600 });
    fs.renameSync(to + '.tmp', to);
  } catch {}
}

function state() {
  clearTimeout(timer);
  timer = setTimeout(() => {
    const e = vscode.window.activeTextEditor;
    // Le terminal prend la main : le dernier fichier regardé reste le bon.
    if (!e || e.document.uri.scheme !== 'file') return;
    const s = e.selection;
    const last = s.end.character === 0 && s.end.line > s.start.line ? s.end.line : s.end.line + 1;
    write('etat.json', { file: e.document.uri.fsPath, start: s.start.line + 1, end: last, text: s.isEmpty ? '' : e.document.getText(s).slice(0, 20000) });
  }, 60);
}

async function hide() {
  if (!shown) return;
  const names = shown;
  shown = undefined;
  for (const g of vscode.window.tabGroups.all)
    for (const t of g.tabs)
      if (t.input instanceof vscode.TabInputTextDiff && names.includes(t.input.modified.fsPath)) await vscode.window.tabGroups.close(t);
}

// L'outil propose une modification : la voici face au fichier actuel. La réponse se donne dans le terminal.
async function proposal() {
  let p;
  try {
    p = JSON.parse(fs.readFileSync(path.join(dir, 'propose.json'), 'utf8'));
  } catch {
    return hide();
  }
  if (shown && shown[0] === p.new) return;
  await hide();
  shown = [p.new];
  const old = fs.existsSync(p.path) ? p.path : p.old;
  await vscode.commands.executeCommand('vscode.diff', vscode.Uri.file(old), vscode.Uri.file(p.new), `${path.basename(p.path)} (proposition)`, { preserveFocus: true, preview: false, viewColumn: vscode.ViewColumn.One });
}

function open(context) {
  if (term && term.exitStatus === undefined) return term.show();
  const base = path.join(context.globalStorageUri.fsPath, 'sessions');
  fs.mkdirSync(base, { recursive: true });
  dir = path.join(base, crypto.randomUUID());
  fs.mkdirSync(dir, { mode: 0o700 });
  state();
  const at = vscode.window.activeTextEditor && vscode.workspace.getWorkspaceFolder(vscode.window.activeTextEditor.document.uri);
  const folder = at || (vscode.workspace.workspaceFolders || [])[0];
  term = vscode.window.createTerminal({
    name: 'CStudio Code',
    shellPath: program(),
    cwd: folder && folder.uri,
    env: { CSCODE_IDE: dir },
    iconPath: new vscode.ThemeIcon('terminal'),
    location: { viewColumn: vscode.ViewColumn.Beside },
    isTransient: true,
  });
  term.show();
  const mine = dir;
  try {
    fs.watch(mine, (_, f) => (!f || f === 'propose.json') && proposal());
  } catch {}
}

function clean(d) {
  if (d) fs.rm(d, { recursive: true, force: true }, () => {});
}

exports.activate = (context) => {
  const on = (x) => context.subscriptions.push(x);
  on(vscode.commands.registerCommand('cstudio-code.open', () => open(context)));
  on(vscode.commands.registerCommand('cstudio-code.mention', () => {
    const e = vscode.window.activeTextEditor;
    if (!e) return;
    const s = e.selection;
    const file = vscode.workspace.asRelativePath(e.document.uri, false).replace(/\\/g, '/');
    const lines = s.isEmpty ? '' : `#L${s.start.line + 1}-${s.end.line + 1}`;
    const fresh = !term || term.exitStatus !== undefined;
    open(context);
    // Un outil qui démarre à peine perdrait le texte.
    setTimeout(() => term.sendText(`@${file}${lines} `, false), fresh ? 2500 : 0);
  }));
  on(vscode.window.onDidChangeActiveTextEditor(state));
  on(vscode.window.onDidChangeTextEditorSelection(state));
  on(vscode.window.onDidCloseTerminal((t) => {
    if (t !== term) return;
    hide();
    clean(dir);
    term = dir = undefined;
  }));
  return { dossier: () => dir, terminal: () => term };
};
exports.deactivate = () => clean(dir);
