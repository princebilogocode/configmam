# CStudio Code

Un outil de code qui travaille avec les modèles installés sur ton ordinateur. Tu décris ce que tu veux ; il lit ton projet, écrit le code, lance les commandes et te montre chaque changement avant de le faire. Il est écrit en Rust, comme le moteur.

Si tu as ouvert les [modèles en ligne](CSTUDIO.md#modèles-en-ligne), `/model` les propose aussi. Ce que l'outil lit de ton projet part alors chez le fournisseur, données personnelles cachées, à partir de ta première demande.

## L'ouvrir

- **Dans configmam** : CStudio, onglet **Code**, puis choisis un dossier. Plusieurs dossiers peuvent être ouverts à la fois.
- **Dans un terminal** : place-toi dans ton projet et tape `cscode`. L'installateur propose de rendre cette commande disponible partout.

La première fois, il demande si le dossier est sûr. La question montre ce que les réglages du dossier demandent : programmes à lancer, droits, variables. Tant que tu n'as pas dit oui, rien de tout cela n'est pris en compte. Si quelqu'un d'autre change ces réglages, la question revient.

Les discussions sont les mêmes des deux côtés : commence dans la fenêtre, reprends dans le terminal avec `cscode --continue`.

## Travailler

| Tu tapes | Effet |
|---|---|
| une demande | l'outil se met au travail |
| `@fichier` | joint un fichier ou une image |
| `!commande` | lance une commande toi-même ; le modèle en voit le résultat |
| `#consigne` | retient une consigne, pour ce projet ou pour tous |
| `/` | montre toutes les commandes |
| `?` | montre les raccourcis clavier |
| échap | interrompt ; deux fois : revient en arrière, discussion et fichiers |
| maj+tab | change la façon de demander ton accord |
| ctrl+o | montre tout : réflexion, résultats complets |
| ctrl+g | ouvre ton éditeur de texte (`$EDITOR` dans un terminal) pour écrire une longue demande |
| ctrl+s | met ton brouillon de côté ; il revient après l'envoi suivant |
| ctrl+b | laisse la commande en cours tourner à côté, et le travail continue |
| `@agent-nom`, `@serveur:adresse` | cite un assistant, ou une ressource d'un serveur MCP |

Tu peux écrire pendant qu'il travaille : ton message est pris en compte dès l'étape suivante.

`/vim` active les touches de vim (modes NORMAL, INSERT, VISUAL ; opérateurs, objets, `.`, `u`). `/keybindings` crée `~/.cstudio/keybindings.json`, où chaque raccourci se change, y compris en deux touches de suite :

```json
{ "bindings": [{ "context": "Chat", "bindings": { "ctrl+x ctrl+d": "command:diff", "ctrl+s": null } }] }
```

### Quand demande-t-il ton accord ?

| Mode | Lire le projet | Modifier | Lancer une commande |
|---|---|---|---|
| Demander | oui | avec ton accord | avec ton accord, sauf les commandes qui ne font que lire |
| Modifications acceptées | oui | oui, dans le projet | avec ton accord |
| Plan | oui | non | seulement ce qui lit |
| Automatique | oui | oui, dans le projet | le modèle juge les commandes ordinaires, le reste avec ton accord |
| Tout accepter (`--dangerously-skip-permissions`) | oui | oui | oui |

En mode automatique, le modèle dit si une commande ordinaire (tests, compilation, lancement du projet) sert ta demande. Il ne voit que tes messages, pas ce que contiennent les fichiers ou les pages lues. Il ne peut permettre que des outils connus de compilation et de test, et les scripts du projet (`npm test`, `cargo build`, `python -m pytest`, `python main.py`…). Tout le reste te reste demandé, comme tout ce dont il doute. Un petit modèle peut se tromper : garde une copie de ton projet, avec Git par exemple.

« Ne plus demander » enregistre une règle pour ce projet, par exemple `Bash(npm test *)`. `/permissions` les montre et les retire. Une règle `deny` l'emporte toujours.

- Une commande est lancée sans question seulement si l'outil connaît chacune de ses options et sait qu'elle ne fait que lire dans le projet. Au moindre doute, il demande.
- Une commande Git demande ton accord si le dépôt contient des réglages qui lancent un programme.
- La commande est montrée telle qu'elle sera lancée : un caractère invisible apparaît en toutes lettres. Si le texte est long, pg préc et pg suiv le font défiler.
- `deny: ["Read(.env)"]` refuse la lecture, la recherche, la modification et les commandes de lecture courantes qui nomment ce fichier (`cat .env`, `git show HEAD:.env`), même en mode « Tout accepter ». Un programme que tu autorises, ou une recherche dans tout un dossier lancée par une commande, peut encore le lire : en mode « Tout accepter », rien ne te le demandera.

## Les commandes

Tape `/` : la liste s'ouvre et se réduit à mesure que tu écris. `/help` les montre toutes. Les noms de Claude Code marchent aussi, comme `/cost`, `/new`, `/settings` ou `/quit`. Les plus utiles :

- `/model` change de modèle, `/think` règle sa réflexion, `/theme` les couleurs.
- `/usage` montre la durée, les tokens, la dépense et la place prise dans la mémoire du modèle.
- `/skills`, `/agents`, `/mcp`, `/plugin`, `/hooks` et `/permissions` montrent et règlent ce qui est branché.
- `/files` liste les fichiers lus et changés, `/tasks` les commandes en arrière-plan, `/recap` rappelle où tu en es.
- `/privacy` dit ce qui reste sur ton ordinateur et ce qui en sort. `/exit` quitte.
- `/compact` résume la discussion, `/context` montre ce qui remplit la mémoire du modèle. Le résumé se fait aussi tout seul quand la place manque.
- `/resume` reprend une ancienne discussion, `/rewind` annule des étapes, `/diff` montre les fichiers changés, `/export` enregistre la discussion.
- `/init` étudie le projet et écrit ses consignes, `/review` relit les changements, `/security-review` y cherche des failles, `/commit` prépare un commit, `/pr-comments` lit les remarques d'une demande de fusion GitHub.
- `/goal tous les tests passent` fixe un but : après chaque réponse, le modèle vérifie s'il est atteint et reprend sinon, trente fois au plus. Un petit modèle peut se tromper en jugeant.
- `/btw question` pose une question à part, qui n'entre pas dans la discussion. `/fork` continue dans une copie.
- `/loop 5m demande` répète une demande tant que la fenêtre est ouverte. `/loop stop` l'arrête.
- `/schedule lun-ven 9:00 demande` la lance à l'heure dite, même fenêtre fermée. Aussi : `30m`, `2h`, `9:00`, `2027-01-15 9:00`. `/schedule` montre les tâches et leur résultat, `/schedule stop identifiant` en retire une.
- `/output-style` change la façon de répondre : normale, concise, explicative, apprentissage, ou la tienne.
- `/doctor` vérifie que tout fonctionne.

## Serveurs MCP

```
/mcp add nom -- npx -y paquet          un programme sur cet ordinateur
/mcp add nom https://adresse/mcp       un serveur à une adresse
/mcp                                   leur état, leurs outils
```

Le fichier `.mcp.json` d'un projet est lu aussi. Chaque serveur qu'il apporte demande ton accord, et le redemande s'il change.

Si un serveur exige un compte, `/mcp login nom` ouvre ton navigateur pour la connexion (OAuth) ; `/mcp logout nom` l'annule. Les jetons restent sur cet ordinateur, dans `~/.cstudio/jetons.json`, et ne sont envoyés qu'à ce serveur. Ce fichier n'est pas chiffré : ne le partage pas. Une clé dans un en-tête (`-H "Authorization: Bearer …"`) fonctionne aussi.

Un serveur peut te poser des questions pendant son travail : l'outil affiche son nom avec chaque question.

### Tâches planifiées

Le planificateur de Windows ou de macOS les lance, tant que ta session est ouverte. Si l'ordinateur était éteint à l'heure dite, Windows les lance dès que possible. Personne n'est là pour donner un accord : une tâche ne peut que lire, sauf si tu la crées en « modifications acceptées » ou en « automatique », ou avec `cscode schedule add … --allowedTools`. Ce qui lui a été refusé est compté, et la discussion se relit avec `/resume`.

### Chrome

`/chrome` relie Chrome par le serveur MCP de l'équipe de Chrome (il faut Node.js 20.19 ou plus). Le modèle ouvre des pages, clique, lit la console et le réseau. La fenêtre a un profil vide : tes comptes n'y sont pas. `/chrome off` arrête tout.

## Dans ton éditeur

`/ide`, ou `cscode ide`, installe l'extension dans VS Code, Cursor, Windsurf et VSCodium. Ensuite :

- `ctrl+échap` ouvre l'outil à côté de ton code ;
- les lignes sélectionnées partent avec ta demande, et le bas de l'écran le dit (`⧉ 3 lignes sélectionnées dans a.py`) ;
- `ctrl+alt+k` cite le fichier et les lignes, comme `@a.py#L3-8`, que tu peux aussi écrire toi-même ;
- chaque modification proposée s'ouvre face au fichier actuel ; tu réponds dans le terminal.

### JetBrains, Zed et les autres

L'outil parle « Agent Client Protocol », version 1. `/ide` l'inscrit chez JetBrains (`~/.jetbrains/acp.json`) : choisis ensuite CStudio Code dans la liste des agents de l'AI Chat. Dans un autre éditeur compatible, donne-lui la commande `cscode acp`. Tu y retrouves la réflexion, les fichiers touchés, les modifications face à face, les demandes d'accord, les modes, le choix du modèle, tes skills et les anciennes discussions.

Sinon, lance `cscode` dans le terminal de l'éditeur.

## Serveurs de langage

`/lsp on` emploie les serveurs de langage déjà installés sur ton PC : rust-analyzer, typescript-language-server, pyright, gopls, clangd, intelephense, ruby-lsp, csharp-ls, lua-language-server, sourcekit-lsp, kotlin-lsp, zls. Après chaque modification, les nouveaux problèmes s'affichent sous le changement et le modèle les reçoit. Il gagne aussi un outil `LSP` : définition, usages, type, plan d'un fichier, appels.

C'est éteint au départ, car un serveur prend de la mémoire à côté du modèle. Une extension peut apporter le sien (`.lsp.json`), et `lspServers` dans tes réglages en ajoute un :

```json
{ "lspServers": { "python": { "command": "pyright-langserver", "args": ["--stdio"], "extensionToLanguage": { ".py": "python" } } } }
```

Ils ne démarrent que dans un projet que tu as accepté, car certains exécutent une partie de son code, comme les macros de Rust.

## Dicter

`alt+m` ou `/voice` ouvre le micro. Parle : chaque phrase s'écrit dans la saisie après un court silence. Relis, puis entrée ; le micro se ferme. Échap le ferme aussi. La transcription se fait sur ton PC, avec un modèle Whisper installé dans CStudio, onglet Voix. `voiceLanguage` (« fr », « en ») dans tes réglages fixe la langue.

## Skills, assistants, extensions

```
/skills add propriétaire/dépôt         depuis GitHub, une adresse Git ou un dossier
/plugin install propriétaire/dépôt     une extension
/plugin marketplace add propriétaire/dépôt     un catalogue d'extensions
/plugin update nom                     reprendre la dernière version
```

Avant d'installer, l'outil montre ce que contient le téléchargement et les programmes qu'il lancerait de lui-même.

Les formats habituels sont reconnus, ce que tu as déjà sert donc tout de suite :

| Élément | Où |
|---|---|
| Skills | `.cstudio/skills/nom/SKILL.md`, `.claude/skills/` |
| Commandes | `.cstudio/commands/nom.md`, `.claude/commands/` |
| Assistants | `.cstudio/agents/nom.md`, `.claude/agents/` |
| Consignes | `AGENTS.md` ou `CLAUDE.md`, et `AGENTS.local.md` pour toi seul |
| Consignes d'un dossier | `AGENTS.md` dans ce dossier, lu quand le travail y arrive |
| Règles | `.cstudio/rules/*.md` ; avec `paths: src/**/*.ts` en tête, seulement pour ces fichiers |
| Façons de répondre | `.cstudio/output-styles/nom.md` |
| Extensions | celles qui ont un `.claude-plugin/plugin.json` |

Les mêmes dossiers existent pour tous tes projets, dans `~/.cstudio/`. Les skills de `~/.claude/` sont lues aussi ; `/config` permet de les ignorer.

L'outil garde aussi quelques notes sur chaque projet d'une fois sur l'autre, dans `~/.cstudio/projects/`. `/memory` montre où, `/config` permet de l'arrêter.

## Réglages

`~/.cstudio/settings.json` vaut partout, `.cstudio/settings.json` pour le projet, `.cstudio/settings.local.json` pour toi dans ce projet.

```json
{
  "model": "bonsai-2-4b",
  "think": "auto",
  "permissions": { "allow": ["Bash(npm test *)"], "ask": [], "deny": ["Read(.env)"], "defaultMode": "default" },
  "env": { "NODE_ENV": "test" },
  "hooks": { "PostToolUse": [{ "matcher": "Edit|Write", "hooks": [{ "type": "command", "command": "cargo fmt" }] }] },
  "statusLine": { "command": "mon-script" }
}
```

- `context` et `maxTokens` limitent la mémoire et la longueur des réponses, `temperature` leur variété.
- `agentModel` donne un autre modèle aux assistants. Avec « Modèles à la fois » sur 2 ou plus dans les réglages de CStudio, les deux restent en mémoire.
- `url` et `key` branchent l'outil sur un autre serveur compatible « chat completions ».
- Les crochets connus : `SessionStart`, `SessionEnd`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `PermissionRequest`, `PermissionDenied`, `Notification`, `PreCompact`, `PostCompact`, `SubagentStart`, `SubagentStop`, `Stop`, `StopFailure`. Un crochet est une commande, une adresse (`http`) ou une question au modèle (`prompt`). Il peut refuser un appel, en changer les arguments ou le résultat ; il ne lève jamais une règle `deny`.

### Réglages imposés

Sur un parc de machines, un administrateur peut écrire un fichier plus fort que tout le reste, ligne de commande comprise :

- Windows : `C:\Program Files\CStudio\reglages-imposes.json`
- macOS : `/Library/Application Support/CStudio/reglages-imposes.json`

Il prend les mêmes clés que `settings.json`, plus : `allowManagedPermissionRulesOnly`, `allowManagedHooksOnly`, `allowedMcpServers`, `deniedMcpServers`, et dans `permissions` : `disableBypassPermissionsMode` et `disableAutoMode` à `"disable"`. Si ce fichier est illisible, l'outil refuse de travailler.

## Dans un script

```
cscode -p "Explique l'erreur" < journal.txt
cscode -p "Corrige les tests" --allowedTools "Edit,Bash(npm test *)" --output-format json
```

Sans personne pour répondre, ce qui n'est pas permis d'avance est refusé.

- `--json-schema` donne une réponse finale en JSON conforme à ton schéma. Types, champs obligatoires et `enum` sont vérifiés, avec deux corrections au plus.
- `--input-format stream-json` reçoit plusieurs demandes de suite, `--include-partial-messages` donne le texte au fil de l'eau.
- `--worktree nom` travaille dans une copie Git à part, sur sa propre branche.
- `--settings`, `--mcp-config`, `--agents`, `--plugin-dir`, `--tools`, `--system-prompt` règlent une seule session.

`cscode --help` donne toutes les options.

## Vitesse

Le modèle doit lire les consignes de l'outil avant de répondre. Elles sont courtes, et les mêmes dans tous tes projets : CStudio les lit une fois, garde cette lecture sur le disque, puis la reprend. L'outil lance cette lecture dès l'ouverture, pendant que tu écris.

Mesuré avec Bonsai 2 4B, processeur seul, sur le portable de référence (16 Go de RAM, quatre cœurs), un essai par ligne :

| Demande | Durée |
|---|---|
| Toute première fois : ajouter une fonction, lancer le test | 2 min 58 s |
| La même demande dans un autre projet, l'outil rouvert | 1 min 07 s |
| Ajouter une fonction, l'outil rouvert | 1 min |
| Une question sur le fichier, dans la foulée | 46 s |

Ces durées vont de l'envoi à la fin de la réponse et comprennent le chargement du modèle pour les trois premières. Les quatre résultats étaient justes.

Sur une version plus récente, la demande « ajoute une fonction soustrait dans calc » a été faite 19 fois de suite : la bonne fonction a été écrite chaque fois. Quand le modèle pouvait lancer le test, il a fallu de 61 à 89 s (trois essais).

## Ce qui diffère de Claude Code

CStudio Code en reprend la présentation, les gestes et les formats de fichiers, avec son propre code et ses propres textes. N'y sont pas :

- tout ce qui passe par un compte ou un service d'Anthropic : sessions dans le nuage, reprise sur un autre appareil, quotas, pages partagées ;
- une extension propre à JetBrains : l'outil y passe par l'AI Chat, qui doit être installé.

## Limites

- La qualité dépend du modèle. Un modèle de 4 milliards de paramètres réussit de petites tâches précises ; pour un grand projet, prends le plus gros que ta machine supporte et donne-lui des demandes courtes.
- Un petit modèle peut glisser une phrase en anglais pendant le travail, ou affirmer qu'un test passe sans l'avoir lancé. Dans un script, l'outil liste lui-même ce qui n'a pas été fait faute d'accord ; dans la fenêtre, fie-toi aux commandes affichées, pas à la phrase de fin.
- La recherche sur Internet passe par DuckDuckGo, sans clé. Elle demande ton accord.
- Sous Windows, les commandes passent par Git Bash s'il est installé, sinon par PowerShell.
- Les fichiers changés par une commande, et non par l'outil lui-même, ne reviennent pas en arrière avec `/rewind`. Un fichier que tu as retouché depuis est laissé tel quel, et l'outil le dit.
