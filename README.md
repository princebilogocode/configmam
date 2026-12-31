<img src="docs/logo-vert.svg" alt="configmam" width="260">

Quelles IA ton PC peut-il lancer ? configmam lit la configuration de ta machine, trie les modèles qui tiennent dans sa mémoire et les lance avec Ollama. Son onglet CStudio fait tourner des IA sans autre logiciel, même plus grosses que ta mémoire. configmam montre aussi, en direct, quel logiciel utilise quoi, et désinstalle les logiciels avec leurs restes.

Applications natives Windows, macOS et Android, avec un moteur écrit en Rust. Gratuites, sous licence MIT.

**[Télécharger pour Windows 10 et 11](https://github.com/princebilogocode/configmam/releases/latest/download/configmam-setup.exe)** (9 Mo, sans droits administrateur) ou **[télécharger pour macOS](https://github.com/princebilogocode/configmam/releases/download/v1.3.1-macos/configmam-mac.dmg)** (6 Mo, Mac à puce Apple, version initiale) ou **[télécharger pour Android](https://github.com/princebilogocode/configmam/releases/download/v0.1.0-mobile/configmam-android.apk)** (7 Mo, Android 9 ou plus récent) · [voir le site](https://princebilogocode.github.io/configmam/)

L'installateur Windows et le paquet macOS ne sont pas signés par un développeur. Si Windows affiche « Windows a protégé votre ordinateur », clique sur « Informations complémentaires », puis « Exécuter quand même ». Sous macOS, au premier lancement d'une version téléchargée, fais un clic droit sur l'application, puis « Ouvrir ».

## Démonstration

[![Installation d'Ollama, choix d'un modèle, puis quatre questions](docs/media/demo.gif)](https://princebilogocode.github.io/configmam/#film)

Essai réel, filmé sur un portable Core i7-6820HQ avec 16 Go de RAM et une Quadro M1000M de 2 Go. Les attentes sont accélérées et leur durée réelle est écrite à l'image. [Vidéo complète](https://princebilogocode.github.io/configmam/#film).

1. Un clic sur « Installer » devant Ollama : 13 minutes, dont près de 6 de téléchargement (2,1 Go).
2. Un clic sur « Lancer » devant Qwen 2.5 abliterated 0.5B : 46 secondes avant la première question.
3. Quatre questions posées en français.

Trois petits modèles « abliterated » ont été chronométrés sur cette machine, avec la même question posée trois fois :

| Modèle Ollama | Vitesse mesurée |
|---|---|
| `huihui_ai/qwen2.5-abliterate:0.5b` | 47 tokens/s |
| `huihui_ai/qwen3-abliterated:0.6b` | 31 tokens/s |
| `huihui_ai/gemma3-abliterated:270m` | 26 tokens/s |

![Les réponses du modèle dans le terminal](docs/media/reponses.webp)

Un modèle aussi petit répond vite et se trompe souvent. Ici, la fonction Python est juste, mais le résultat annoncé (« dlrow ,Wnoll ») est faux. « Abliterated » veut dire que le modèle a été modifié pour ne plus refuser de répondre : ses réponses n'ont plus de garde-fous.

## Ce que fait configmam

**En direct.** Processeur, mémoire, carte graphique, disque et réseau, avec les logiciels qui consomment le plus.

![Page En direct](docs/media/direct.webp)

**Mémoire.** Ce qui occupe vraiment la RAM, y compris les machines virtuelles que le Gestionnaire des tâches réunit sous le nom « vmmem ». Tu peux éteindre une machine Hyper-V, arrêter WSL et choisir les logiciels qui s'ouvrent avec Windows. Rien n'est forcé ni désinstallé, et chaque réglage se remet comme avant. Sous macOS, la page montre la mémoire et les agents de démarrage (launchd), que tu peux activer ou désactiver.

![Page Mémoire](docs/media/memoire.webp)

**Logiciels.** Un clic droit arrête un logiciel avec toutes ses tâches de fond.

![Menu du clic droit sur un logiciel](docs/media/logiciels.webp)

**Installer.** Tous les logiciels installés, triés par place occupée. La désinstallation en profondeur cherche ensuite les dossiers et clés de registre oubliés (sous macOS : les préférences, caches et agents de démarrage), et te montre la liste avant de supprimer.

![Page des logiciels installés](docs/media/installer.webp)
![Liste des restes trouvés après une désinstallation](docs/media/nettoyage.webp)

**Ma machine.** La fiche technique complète.

![Page Ma machine](docs/media/machine.webp)

**IA en local.** Les modèles et les logiciels adaptés à ta machine, le catalogue Ollama et la recherche dans Hugging Face.

![Page IA en local](docs/media/ia.webp)
![Recherche dans Hugging Face](docs/media/huggingface.webp)

**CStudio.** Discuter, coder, lire des images et des documents, créer des images, des vidéos, des chansons, de la musique et des bruitages, faire lire un texte et transcrire un enregistrement, sans rien envoyer sur Internet. Des modèles en ligne peuvent s'y ajouter si tu les ouvres : voir plus bas.

![Discussion avec un modèle de 30 milliards de paramètres](docs/media/cstudio.webp)
![Création d'une image](docs/media/cstudio-images.webp)
![Vidéo créée par un modèle de 30 milliards de paramètres sur une carte de 2 Go](docs/media/cstudio-videos.webp)

Les grands modèles d'OpenAI, gpt-oss-120b et gpt-oss-20b, y tournent aussi, comme Qwen3-Coder 30B. CStudio garde en mémoire les parties les plus demandées et lit le reste sur le SSD. Vitesses d'écriture mesurées sur le portable de la démonstration, avec 16 Go de RAM :

| Modèle | Taille | Fidèle (calcul exact) | Équilibré (conseillé) | Rapide |
|---|---|---|---|---|
| **gpt-oss-120b**, 117 milliards de paramètres | 63,4 Go, réparti sur deux SSD | 0,40 token/s | 0,31 token/s, mémoire encore vide | 0,52 à 0,84 token/s |
| **gpt-oss-20b** | 12,1 Go | non donné | 4,3 tokens/s | 5,1 tokens/s |
| Qwen3-Coder 30B | 18,6 Go | 4,1 tokens/s | 6,4 tokens/s | 7,7 tokens/s |

gpt-oss-120b est quatre fois plus gros que la mémoire de ce PC. Il répond juste et en bon français, mais quelques phrases demandent plusieurs minutes : garde-le pour les questions qui peuvent attendre. gpt-oss-20b convient mieux à une discussion. Ces vitesses baissent quand d'autres logiciels occupent la mémoire.

- Un modèle de 4 milliards de paramètres écrit à 20 tokens/s sur le processeur seul, avec 1,6 Go de RAM. llama.cpp en fait 7 avec le même modèle.
- Des morceaux de musique instrumentale jusqu'à dix minutes, et la suite d'un morceau déjà créé, avec un autre style si tu veux. Trois minutes de musique demandent environ trois minutes de calcul sur le portable de la démonstration. Sur Mac, deux minutes au plus.
- Des chansons avec paroles : rap, R&B, pop, K-pop, afrobeats et onze autres styles. Colle tes paroles ou fais-les écrire, choisis la durée ou laisse le modèle décider. Trente secondes chantées demandent 2 min 37 s sur ce portable. Ta voix, enregistrée ou envoyée une fois, peut remplacer celle du modèle. Sur Mac, les chansons ne sont pas encore disponibles.
- Une lecture à voix haute naturelle : douze voix, ou la tienne à partir de dix secondes d'enregistrement. Treize façons de parler se placent dans le texte (`[joyeux]`, `[triste]`, `[chuchoté]`), ainsi que des silences (`[pause 2s]`), avec la vitesse et l'intonation au choix. Un texte de 12 400 caractères a donné 16 min de son en 10 min. Pas encore sur Mac, où les voix légères restent disponibles.
- Dans la recherche Hugging Face, les modèles d'images, de vidéo, de voix, de musique et de transcription que CStudio sait lancer s'installent en un clic, avec les fichiers qui les accompagnent.
- Notre moteur calcule par défaut. Les réglages permettent de lui préférer llama.cpp, sa3.cpp, whisper.cpp ou stable-diffusion.cpp.
- Conversation à voix haute, projets et dossiers pour ranger les discussions, et une page de réglages complète.
- Des images sans carte graphique : 512 × 512 en moins de 50 s sur le processeur de ce portable, à partir d'un texte ou d'une autre image.
- Des vidéos sans grosse carte : une seconde en 832 × 480 en moins de 11 min avec Wan 2.2 5B, sur le processeur seul. Un modèle de 30 milliards de paramètres, réduit de 60 à 18 Go pendant son arrivée, a créé une seconde de vidéo en 45 min sur ce même portable, avec une carte de 2 Go. Le calcul peut s'arrêter et reprendre.
- Les modèles viennent d'Ollama ou de Hugging Face, et s'installent dans CStudio, Ollama, LM Studio ou plusieurs à la fois. configmam conseille le plus adapté.
- Au premier lancement, CStudio télécharge le moteur de ta carte graphique, s'il y en a une.
- Claude Code, opencode, Codex et DeepSeek Harness s'ouvrent branchés sur ton modèle, sans toucher à leur configuration.

Fonctionnement, mesures et limites : [CSTUDIO.md](CSTUDIO.md). Deux documents de Prince BILOGO présentent CStudio : un [article scientifique](https://princebilogocode.github.io/configmam/publications/article-cstudio.pdf) (7 pages) et une [fiche technique](https://princebilogocode.github.io/configmam/publications/fiche-technique-cstudio.pdf) (2 pages).

### Modèles en ligne, si tu le veux

Pour ne pas dépendre de la puissance de ton PC, CStudio sait aussi se servir de modèles par API, avec ta propre clé : DeepSeek, Claude, OpenAI, OpenRouter, Venice, Qwen, Kimi, Mistral, Gemini, Groq et Grok pour discuter et coder ; fal.ai, kie.ai, Seedance, Venice et OpenAI pour créer des images, des vidéos, de la musique ou des voix.

- **Fermé par défaut.** Un seul bouton, dans CStudio, Réglages, ouvre ou ferme tout. Fermé, aucune demande ne part.
- **Tes données personnelles restent sur ton PC.** Noms, e-mails, téléphones, adresses, dossiers, comptes, mots de passe et clés sont remplacés par des repères avant l'envoi, puis remis dans la réponse. Chaque réponse montre ce qui a été caché, et tu peux relire le texte exact de chaque envoi.
- Le fournisseur lit quand même le sens de ta demande, et connaît ton compte chez lui et ton adresse Internet. Un détail personnel que rien ne signale peut passer : une liste de mots à cacher sert à ça.
- C'est payant, facturé par le fournisseur. CStudio compte les tokens et peut s'arrêter à une limite par jour.

Détails et limites : [CSTUDIO.md](CSTUDIO.md#modèles-en-ligne).

### CStudio Code, l'outil de code

Un outil de code avec tes propres modèles, dans l'onglet **Code** de CStudio ou dans un terminal avec `cscode`. Il lit ton projet, modifie les fichiers, lance les commandes et vérifie son travail. Chaque changement s'affiche avant d'être fait, et `/rewind` revient en arrière.

![CStudio Code propose une modification](docs/media/code.webp)

- Serveurs MCP (avec connexion par navigateur), skills, assistants, commandes, crochets, extensions, touches de vim, raccourcis à ton goût, dictée au micro, serveurs de langage, extension pour VS Code, agent pour JetBrains et Zed, tâches planifiées, pilotage de Chrome. Les formats habituels (`SKILL.md`, `.mcp.json`, `AGENTS.md`, `CLAUDE.md`) sont reconnus.
- Cinq façons de demander ton accord, dont un mode plan qui prépare sans rien toucher et un mode où le modèle juge les commandes ordinaires.
- Avec « Modèles à la fois », la discussion et l'outil de code gardent chacun leur modèle en mémoire, jusqu'à quatre.

Commandes, réglages, mesures et limites : [CODE.md](CODE.md).

### Benchmark

Page **Benchmark** du menu : cent épreuves en 17 domaines, de la plus simple à la plus difficile, pour savoir ce que tes modèles valent sur ta machine.

![Résultats d'un modèle dans la page Benchmark](docs/media/benchmark.webp)

- Coche un ou plusieurs modèles et lance : les épreuves s'enchaînent sans toi. Tu peux mettre en pause, fermer et reprendre, ou lancer une seule épreuve.
- Calcul, logique, code, outils et images à lire sont corrigés par le programme. Les textes, les jeux, les images et les vidéos se regardent côte à côte et se notent avec des étoiles.
- Le code écrit par un modèle est exécuté à l'écart du PC, sans accès au réseau.
- La note ne compare que les épreuves passées par tous les modèles choisis. Rapport en page web, PDF, CSV ou JSON.

C'est une petite série faite pour configmam, pas un classement officiel.

### Le piloter par API ou par un agent IA

- La page **API et agents** crée des clés pour tes programmes, tes scripts et tes agents IA. Chaque clé a ses droits, sa date d'expiration et son rythme ; tu la mets en pause ou la supprimes quand tu veux.
- Quinze droits, de « Voir l'ordinateur » à « Désinstaller des logiciels ». Les plus sensibles se règlent sur **Non**, **Avec mon accord** ou **Oui** : avec ton accord, une fenêtre montre l'action exacte et attend ta réponse.
- `configmam --mcp` est un serveur MCP : Claude Code, Codex et les autres agents s'y branchent avec le texte que la page prépare. La même clé sert à l'API HTTP locale.
- L'accès est éteint au départ, ne répond qu'à cette machine, et un journal garde ce que chaque clé a demandé.

Actions, exemples et limites : [API.md](API.md).

### Sur téléphone

configmam existe aussi en application native pour Android, et son code pour iPhone est prêt à compiler. Le moteur CStudio y tourne dans le téléphone : une fois le modèle installé, plus besoin de connexion.

- **Discuter, faire lire un texte, dessiner.** Douze voix en six langues avec le ton et la vitesse au choix ; des images décrites en français, que le modèle de texte installé traduit pour le modèle d'images.
- **Modèles.** Ceux que ton téléphone supporte sont conseillés en haut. La recherche Hugging Face se fait par nom, se trie (tendance, téléchargements, j'aime, plus récents) et se filtre : texte, sans censure, voix, images. Les modèles trop gros ou illisibles par CStudio sont masqués, et leur nombre est indiqué.
- **Appareil et Logiciels.** La fiche du téléphone, sa mémoire, son stockage et, sur Android, ses applications (iOS ne les montre à aucun logiciel).

Mesuré sur un téléphone Android à puce Helio G99 et 8 Go de RAM : 15,7 tokens/s avec Bonsai 2 2B, 5 secondes de voix en 11 secondes au premier lancement, une image de 384 × 384 en 1 min 09.

Limites : la voix se limite à la famille ZONOS3 Mini et les images à Stable Diffusion 1.5. La musique, les chansons, la vidéo et le pilotage par API restent sur ordinateur.

Les captures masquent les logiciels personnels de la machine de test.

## Compiler

### Windows

```powershell
cargo test
cargo build --release
```

Pour produire l'installateur publié (Inno Setup 6 et Git Bash requis) : `bash outils/livrer.sh`. Le script efface les chemins personnels de l'exécutable et s'arrête s'il en reste.

L'installateur sort dans `dist\`. Il s'installe pour l'utilisateur courant, sans droits administrateur.

`configmam.exe --page ia` ouvre directement une page (`direct`, `memoire`, `logiciels`, `installer`, `machine`, `ia`, `cstudio`, `code`, `benchmark`, `api`, `modeles`, `huggingface`).

### macOS

Sur un Mac à puce Apple, avec les outils de développement (Xcode Command Line Tools) :

```sh
cargo test
cargo build --release
bash outils/livrer_mac.sh
```

Le script crée `dist/configmam.app`, `dist/configmam-mac.dmg` et `dist/configmam-mac.zip`. Il signe l'application avec une signature ad hoc et efface les chemins personnels de l'exécutable. Les moteurs de CStudio (llama.cpp, stable-diffusion.cpp, sa3.cpp, sherpa-onnx) sont téléchargés au premier usage, comme sous Windows.

L'aide Swift qui écrit les vidéos en MP4 est compilée automatiquement si `swiftc` est présent. Sinon, CStudio utilise `ffmpeg` s'il est installé (`brew install ffmpeg`).

Un exemple de workflow GitHub Actions pour construire le paquet macOS est rangé dans `outils/macos-ci.yml` ; le copier dans `.github/workflows/macos.yml` pour l'activer.

Dans le paquet, l'exécutable se trouve dans `configmam.app/Contents/MacOS/configmam` ; `--page ia` y fonctionne de la même façon.

### Android

Avec le NDK 28, un JDK 17, `cargo install cargo-ndk` et `rustup target add aarch64-linux-android` :

```sh
bash outils/android.sh
```

L'APK sort dans `android/app/build/outputs/apk/release/`. Il demande Android 9 ou plus récent et une puce ARM 64 bits.

### iPhone

Sur un Mac, avec Xcode 16 ou plus récent : `bash outils/ios.sh` compile l'application pour le simulateur. Pour l'installer sur un iPhone (iOS 17 ou plus récent), lance `bash outils/ios.sh --coeur`, ouvre `ios/configmam.xcodeproj` et choisis ton équipe de signature.

## Code

| Fichier | Rôle |
|---|---|
| `src/sys.rs` | Mesures en direct : un appel noyau pour tous les processus, compteurs PDH pour GPU, disque et réseau |
| `src/hw.rs` | Fiche technique, lue une fois au démarrage |
| `src/ai.rs` | Catalogue de modèles, estimation, détection d'Ollama, Strata, Pinokio, etc. |
| `src/catalogue.rs` | Bibliothèque Ollama complète et modèles « abliterated », **généré** par `outils/maj_catalogue.py` |
| `src/hf.rs` | Recherche en direct dans Hugging Face |
| `src/setup.rs` | Installation et ouverture des logiciels d'IA avec winget |
| `src/procs.rs` | Arrêt d'un logiciel et de ses tâches de fond |
| `src/memory.rs` | Répartition de la mémoire, machines virtuelles, WSL, démarrage de Windows |
| `src/installed.rs` | Logiciels installés, tailles, désinstallation, nettoyage des restes |
| `cstudio/` | Le moteur CStudio : lecture GGUF, calcul, cache, serveur local |
| `code/` | CStudio Code : agent, outils, droits, MCP, skills, affichage dans le terminal |
| `src/app_code.rs` | Le même outil dans la fenêtre |
| `src/studio/` | Moteurs téléchargés, installation des modèles, images, vidéos, voix, documents, connexions |
| `mobile/` | Le cœur commun aux téléphones : catalogue, recherche Hugging Face, discussions, voix, images |
| `android/` | L'application Android, en Kotlin et Compose |
| `ios/` | L'application iPhone, en SwiftUI |
| `src/api/` | Clés d'accès, droits, serveur HTTP local, serveur MCP et table des actions |
| `src/win.rs` | Lancement de programmes, élévation, HTTPS par WinHTTP |
| `src/essai.rs` | Rejoue les clics écrits dans un fichier (`CONFIGMAM_ESSAI`) pour filmer les démonstrations, absent de la version livrée |
| `src/app*.rs`, `src/theme.rs` | Les pages, les couleurs, les composants |
| `src/*_mac.rs` | Portage macOS : mesures, fiche machine, mémoire, logiciels installés, processus, installation, réseau et icônes |
| `cstudio/src/os_unix.rs`, `vram_unie.rs` | Moteur CStudio sur macOS, iOS et Android : mémoire, fichiers, pas de cache VRAM sur mémoire unifiée |
| `cstudio/src/neon.rs` | Calculs du moteur pour les puces ARM |
| `outils/aide_video.swift` | Écrit les vidéos MP4 avec AVFoundation sur macOS |
| `outils/livrer_mac.sh`, `outils/macos-ci.yml` | Construction du paquet macOS et exemple de workflow GitHub Actions |
| `assets/logo/build_logo.py` | Génère tous les SVG du logo |

## Mettre à jour les modèles

`python outils/maj_catalogue.py` relit la bibliothèque Ollama et réécrit `src/catalogue.rs`. La table `MODELS` de `src/ai.rs` est la sélection qui sert aux recommandations ; elle se modifie à la main.

## Règles du nettoyage en profondeur

`path_ok` et `key_ok` dans `src/installed.rs` sont les barrières : jamais une racine, Windows, un dossier partagé, les documents de l'utilisateur, ni le dossier d'un autre logiciel. L'instance administrateur les revérifie. Un chemin qui passe par une jonction est refusé, et les dossiers parents sont verrouillés pendant la suppression. Un reste n'est proposé que si son nom correspond exactement. Le registre est exporté dans `%LOCALAPPDATA%\configmam\sauvegardes` avant toute suppression ; si l'export échoue, rien n'est supprimé.

## Comment la vitesse est estimée

Pour écrire un token, la machine relit les poids actifs du modèle. La vitesse vaut donc environ `débit mémoire × 0,6 ÷ (taille lue + 0,6 Go)`, en séparant la part sur la carte graphique et la part en RAM. Les 0,6 Go représentent le travail fixe de chaque token ; ils sont calés sur les trois mesures ci-dessus et l'écart atteint 60 % sur la plus défavorable. C'est un ordre de grandeur. Pour NVIDIA, le débit vient du pilote ; pour AMD et Intel, d'une table de valeurs publiées.

## Limites connues

- Les processus protégés (antivirus, système) ne peuvent pas être arrêtés.
- Les droits d'une clé limitent ce qui passe par configmam. Un agent qui dispose aussi d'un terminal garde ce que ce terminal lui permet.
- La page Mémoire ne montre ni les services ni les tâches planifiées qui se lancent avec Windows. Sous macOS, seuls les agents launchd des dossiers LaunchAgents et LaunchDaemons sont listés, pas les éléments d’ouverture de session des réglages Système.
- Allumer ou éteindre une machine Hyper-V demande une autorisation administrateur. Les machines éteintes en dehors de configmam ne sont pas listées.
- Les restes rangés sous un nom sans rapport avec le logiciel ne sont pas trouvés.
- La taille des modèles Hugging Face est estimée d'après leur nom, puis exacte dans « Voir les versions ».
- La température du processeur n'est pas affichée : Windows ne la donne pas sans pilote noyau.
- Le réseau est mesuré pour la machine entière, pas par logiciel : cela demanderait les droits administrateur.
- La colonne « E/S » d'un logiciel compte toutes ses lectures et écritures, y compris le cache et les échanges entre processus.
- L'exécutable n'est pas signé : SmartScreen peut avertir au premier lancement sur un autre PC.
- La version macOS est prévue pour les Mac à puce Apple (arm64). Les paquets officiels des moteurs de CStudio sont arm64 ; les Mac Intel ne sont pas pris en charge pour l'instant.
- Sur macOS, CStudio n'utilise pas de cache VRAM dédié : les experts restent en RAM et sur le SSD. Les calculs NEON ne sont pas optimisés comme les calculs AVX2 de Windows ; la version peut être plus lente.
- La transcription macOS utilise `whisper-cli` (whisper.cpp), installé avec Homebrew ; sans Homebrew, elle n'est pas disponible. La création de vidéos utilise AVFoundation (livré avec macOS) ou `ffmpeg`.
- La version macOS n'est pas notariée : au premier lancement, fais un clic droit sur l'application, puis « Ouvrir ». Le micro demande l'autorisation de macOS.

## Licence

[MIT](LICENSE). Les programmes dont notre moteur s'inspire sont cités dans [LICENCES-TIERCES.md](LICENCES-TIERCES.md). Chaque modèle garde sa propre licence ; YuE2 est réservé à un usage non commercial.
