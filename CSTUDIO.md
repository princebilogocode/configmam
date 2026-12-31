# CStudio

L'onglet de configmam qui fait tourner des IA en local, y compris des modèles plus gros que la mémoire du PC.

## Pour qui

Les PC ordinaires, sans carte graphique ou avec une petite. Machine de référence : i7-6820HQ (4 cœurs), 16 Go de RAM, Quadro M1000M de 2 Go, SSD à 416 Mo/s.

## Les moteurs

| Moteur | Rôle | Origine |
|---|---|---|
| **Moteur CStudio** (dossier `cstudio`, Rust) | Modèles à experts (MoE) plus gros que la mémoire, modèles à trois valeurs (Bonsai 2), transcription (Whisper), musique et bruitages (Stable Audio 3), chansons (ACE-Step 1.5), lecture naturelle et empreinte de voix (ZONOS3 Mini), images (Stable Diffusion 1.5), vidéos (Wan 2.2 5B) sur processeur compatible AVX2 | Notre code |
| **llama.cpp** | Autres modèles de texte, lecture d'images | Binaire officiel, MIT |
| **stable-diffusion.cpp** | Autres modèles d'images, vidéos de LingBot, et tout le reste avec une carte de 5 Go et plus ou un processeur sans AVX2 | Binaire officiel, MIT |
| **audio.cpp** | Chansons avec YuE2, séparation de la voix et chant avec ta voix | Binaire du projet, Apache-2.0 |
| **sherpa-onnx** 1.13 | Voix légères | Binaire officiel, Apache-2.0 |
| **sa3.cpp** 0.2.9 | Musique et bruitages, seulement avec une carte de 5 Go et plus, ou un processeur sans AVX2 | Binaire du projet, MIT |
| **whisper.cpp** | Transcription, seulement pour les processeurs sans AVX2 | Binaire officiel, MIT |

Les binaires sont téléchargés à la demande, selon la plateforme et la carte (CUDA, Vulkan, Metal ou processeur). Versions et empreintes SHA-256 sont figées dans `src/studio/engines.rs`. sherpa-onnx reste en 1.13 : la 2.0 a retiré la conversion du texte en phonèmes, sans laquelle les voix françaises sont muettes. Sur macOS, Whisper n'est pas fourni en binaire par son éditeur : CStudio l'installe avec Homebrew (`whisper.cpp`).

### Matériel pris en charge

| Matériel | Moteur choisi | Vérification |
|---|---|---|
| NVIDIA, moins de 5 Go ou ancienne | Vulkan | Texte et images essayés sur Quadro M1000M |
| NVIDIA, 5 Go et plus | CUDA 12 ou 13 | Empreintes vérifiées, les trois moteurs détectent la Quadro, réponse juste avec CUDA 12 (texte). Pas essayé sur une carte de 5 Go et plus, ni en images : ce paquet commence à la génération 6.1 |
| Intel | Vulkan | Lecture d'images essayée sur HD 530. Cartes Arc non essayées |
| AMD | Vulkan | Choix et répartition couverts par des tests automatiques. **Aucun essai sur une vraie carte AMD** |
| Sans carte | Processeur | Texte essayé avec le même binaire, hors de l'application |
| Apple Silicon (Mac à puce Apple) | Metal | Texte essayé dans l'application avec llama.cpp Metal sur un MacBook Pro M1 de 8 Go (modèle d'essai de 1,1 Mo) ; voix essayée avec sherpa-onnx. Images, vidéos et musique non essayées sur Mac |

Si un moteur ne démarre pas, CStudio essaie le suivant : CUDA, puis Vulkan, puis le processeur. Sur macOS, il n'y a pas de choix de carte : les moteurs officiels utilisent Metal, la voix reste sur le processeur, et la transcription passe par whisper.cpp (notre moteur exige AVX2, absent des puces Apple). Le cache VRAM dédié (Direct3D 12) n'existe pas : les experts restent en RAM et sur le SSD.

## Les idées du moteur

Un modèle à experts ne consulte que quelques experts par mot.

1. **Précision progressive.** Chaque expert 4 bits est rangé en deux couches : l'ébauche (bits forts, 55 % du poids) et le détail (bits faibles). Les deux réunis redonnent le poids d'origine au bit près.
2. **Budget d'erreur.** Le réglage fixe la part d'erreur admise. Un expert qui pèse peu dans le mot en cours répond avec son ébauche, sans attendre le SSD. La question est lue deux fois plus finement que la réponse : mémoire vide, c'est elle qui faisait l'essentiel des dégâts.
3. **Trois étages.** Les experts les plus demandés montent du SSD à la RAM, puis à la carte graphique. La popularité vieillit vite (facteur 1,1 par passage) : sur 470 passages enregistrés, 69 % des experts étaient déjà en mémoire, contre 52 % avec un vieillissement lent.
4. **Lecture d'avance.** Les experts de la couche suivante sont demandés avant qu'on en ait besoin.
5. **Mémoire élastique.** Le cache rend de la RAM dès qu'il reste moins que la marge choisie pour les autres logiciels.
6. **PC utilisable.** Priorité basse, un fil par cœur physique.
7. **Deux disques.** Un très gros modèle se partage selon le débit mesuré de chacun, pour que le plus rapide n'attende pas l'autre. Le cache garde plus longtemps ce qui vient du disque lent.
8. **Consignes gardées.** Ce que le modèle a retenu des consignes est écrit sur le disque et relu au démarrage suivant, au bit près.
9. **Rien en double.** Un gros modèle est rangé pendant son téléchargement, sans écrire l'original. S'il était déjà sur le disque, chaque poids est comparé avant de supprimer l'original.

Les modèles à trois valeurs ont leur propre calcul, tout en nombres entiers. La tête de prédiction de Bonsai 2 propose un mot d'avance, vérifié en même temps que le suivant : le texte est le même, il sort plus vite.

[Strata](https://github.com/Niko1221/Strata) (MIT) a été étudié pour comparaison ; aucun code n'en est repris. Le format d'entrée est le GGUF de [ggml](https://github.com/ggml-org/ggml).

## Les vidéos

Notre moteur calcule Wan 2.2 5B (`cstudio/src/film.rs`), stable-diffusion.cpp calcule LingBot-Video. CStudio organise le tout (`src/studio/video.rs`, `src/studio/flux.rs`, `cstudio/src/compact.rs`) :

1. **Compression en flux.** Un modèle trop gros pour être téléchargé entier est compressé en 4 bits pendant qu'il arrive : l'original n'est jamais écrit sur le disque. Chaque fichier d'origine est vérifié par son empreinte, et une coupure ne fait refaire que le fichier en cours. Les parties sensibles (attention, aiguillage des experts, normalisation) gardent 8, 16 ou 32 bits. Le choix de l'échelle, essayé bloc par bloc, réduit l'erreur de 7 % par rapport à la méthode habituelle.
2. **Un état par étape.** L'état est écrit sur le disque après chaque étape. On peut arrêter, éteindre le PC, puis reprendre. La mémoire accordée est recalculée avant chaque étape.
3. **La puce la plus rapide.** Avec stable-diffusion.cpp et une petite carte, une étape est essayée sur la carte et une sur le processeur ; la suite va au plus rapide. Si le pilote de la carte lâche, l'étape recommence sur le processeur.
4. **Des calculs courts.** Windows coupe une carte occupée plus de deux secondes par une seule opération. Le calcul est découpé couche par couche, et la longueur d'un passage dépend de la carte.
5. **Des passages enchaînés.** Une longue vidéo se fait par morceaux, chacun partant de la dernière image du précédent : la mémoire ne grandit pas avec la durée. L'image peut dériver peu à peu.
6. **Le réalisateur.** LingBot-Video attend une description structurée en anglais. Son propre encodeur de texte, Qwen3-VL 4B, réécrit d'abord la demande.

| Modèle | Origine | Sur le disque |
|---|---|---|
| Wan 2.2 5B Turbo | `hum-ma/Wan2.2-TI2V-5B-Turbo-GGUF` | 7,1 Go avec l'encodeur de texte |
| LingBot-Video 30B, version 8 étapes | `robbyant/lingbot-video-moe-dmd-30b-a3b`, Apache-2.0 | 17,7 Go au lieu de 60,3, plus 2,5 Go d'encodeur |

Ce que fait notre moteur pour Wan :

- **Des poids multipliés sans être dépliés** (`cstudio/src/small.rs`). Ils restent sur 4 et 6 bits et le produit se fait en entiers : 123 à 176 milliards de multiplications par seconde sur quatre fils, contre 53 à 76 en les changeant d'abord en flottants. L'entrée est ramenée à huit bits par paquets de 256 valeurs.
- **Les mots vides comptés une fois.** Le modèle attend 512 mots. Les places vides sont identiques : une seule est calculée, et son poids dans l'attention vaut pour toutes. Le résultat est le même.
- **Le modèle reste en mémoire** d'une étape à l'autre s'il y a la place, sinon il est relu couche par couche.

L'échantillonnage de LingBot suit le programme de l'éditeur : mêmes niveaux de bruit, transition DDIM au-dessus de 0,5, Euler en dessous.

## Mesures

Qwen3-Coder-30B-A3B Q4_K_M (18,6 Go) sur la machine de référence, qui a 16 Go de RAM :

| Moteur | Réglage | Écriture |
|---|---|---|
| llama.cpp b13712, processeur (`--no-repack --no-warmup`) | exact | 2,6 tokens/s |
| CStudio | Fidèle | 4,1 tokens/s |
| CStudio | **Équilibré** (0,1, par défaut) | 6,4 tokens/s |
| CStudio | Rapide (0,2) | 7,7 tokens/s |

- CStudio : une seule mesure par réglage, cache vide au départ, une question de code, 100 tokens écrits, 2 Go laissés au PC. La mesure de llama.cpp date d'un autre jour et d'une autre question : l'écart est indicatif.
- En Fidèle, la vitesse dépend du texte. Sur du code, 79 mots proposés d'avance sur 84 étaient justes. Une mesure plus ancienne, avec moins de mémoire libre, donnait 1,3 token/s.

Précision, mesurée sur gpt-oss-20b et deux textes de 120 mots dans le pire cas, comme si aucun expert n'était en mémoire :

| Réglage | Même mot que le modèle complet | Écart (divergence KL) |
|---|---|---|
| Équilibré (0,1) | 96 à 97 % | 0,018 |
| Rapide (0,2) | 88 à 92 % | 0,049 |
| 0,3, retiré | 85 à 87 % | 0,11 |

Jusqu'à la version 1.2, Équilibré valait 0,2 et Rapide 0,3. L'ancien Rapide faisait dérailler gpt-oss-120b quand sa mémoire était froide.

gpt-oss-120b (117 milliards de paramètres, 63,4 Go) sur la même machine de 16 Go, réparti sur deux SSD à 410 et 120 à 180 Mo/s :

| Réglage | Écriture |
|---|---|
| Fidèle | 0,40 token/s |
| Équilibré | 0,31 token/s, mémoire froide |
| Rapide | 0,52 à 0,84 token/s |

Il répond juste et en bon français, mais une réponse de quelques phrases prend plusieurs minutes. C'est fait pour une question qui peut attendre, pas pour discuter.

Bonsai 2 4B (Apache-2.0), quatre fils, processeur seul, PC au calme, cinq demandes de 100 mots :

| Moteur | Écriture | Lecture de la question |
|---|---|---|
| llama.cpp b13712 (`llama-bench`) | 6,9 tokens/s | 10 tokens/s |
| CStudio, sans mot d'avance | 16,9 tokens/s | 39 tokens/s |
| CStudio, un mot d'avance | 19,0 à 21,3 tokens/s, 20,4 en moyenne | 39 tokens/s |

- Pic de mémoire du moteur : 1,6 Go. L'essai n'a pas été fait sur un vrai PC de 4 Go.
- Même qualité : perplexité de 15,19 contre 15,22 pour llama.cpp sur 765 mots.
- Un autre logiciel qui calcule en même temps peut diviser cette vitesse par deux.

gpt-oss-20b (12,1 Go) : 4,3 tokens/s en Équilibré, 5,1 en Rapide.

Transcription (`cstudio/src/ear.rs`), quatre fils, processeur seul, ouverture du modèle comprise. Textes français lus par la voix Siwis, avec ou sans souffle ajouté, comparés mot à mot au texte d'origine :

| Modèle | Enregistrements | whisper.cpp | CStudio | Mots faux, whisper.cpp | Mots faux, CStudio |
|---|---|---|---|---|---|
| Whisper base, langue à deviner | 6, soit 136 s | 48,0 s | 15,6 s | 56 sur 460 | 53 sur 460 |
| Whisper small, en français | 3, soit 59 s | 48,4 s | 22,9 s | 12 sur 196 | 12 sur 196 |
| Whisper large v3 turbo, en français | 2, soit 37 s | 88,3 s | 36,2 s | 1 sur 118 | 1 sur 118 |

- Une question de 3 s, comme dans une conversation : 0,4 s au lieu de 0,95 s avec Whisper base.
- Pic de mémoire : 139 Mo avec base, 788 Mo avec large v3 turbo.
- Aucun essai avec de vraies voix ni avec une autre langue que le français.

Conversation à voix haute (Whisper base, Bonsai 2 4B, voix Siwis), mesurée quand whisper.cpp faisait encore l'écoute : premier son 4,4 s après la fin de la phrase, 11,6 s la première fois. Essai fait avec une question enregistrée, pas avec un vrai micro. Voix clonée (Pocket TTS, français, processeur) : 0,81 à 0,93 fois le temps réel.

- La vitesse suit la RAM disponible. Quand d'autres logiciels n'ont laissé que 0,4 à 3 Go au cache, l'ancien Équilibré (0,2) a donné 0,9 à 1,7 token/s. CStudio l'indique alors au-dessus de la discussion.
- Strata n'a pas été mesuré : cette carte est sous son minimum.

Pour les modèles qui tiennent en mémoire, CStudio choisit la répartition de llama.cpp : le modèle sur la vraie carte, la lecture d'images sur la puce intégrée. Avec llama.cpp, Bonsai 2 4B passe ainsi de 4,3 à 10,2 tokens/s. CStudio l'emploie quand la discussion contient une image, ou quand la carte a 5 Go et plus. Les petites cartes reçoivent des lots de 128, sinon Windows les croit figées et les réinitialise.

Autre durée sur cette machine : 5,8 s de voix en 3,7 s.

Images (`cstudio/src/paint.rs`, `cstudio/src/conv.rs`), DreamShaper 8 LCM, 6 étapes, ouverture du modèle comprise :

| Image | stable-diffusion.cpp sur la Quadro | stable-diffusion.cpp sur le processeur | CStudio, processeur, quatre fils |
|---|---|---|---|
| 512 × 512 | 63 s | 231 s | 47 à 50 s |
| 512 × 512 à partir d'une autre image | non mesuré | non mesuré | 38 s |
| 512 × 768 | non mesuré | non mesuré | 77 s |

La fidélité à la demande n'est renforcée que pendant la première moitié des étapes : c'est ce qui fait gagner 9 à 13 s, sans différence visible sur nos essais.

Vidéos sur la machine de référence :

| Modèle | Vidéo | Une étape sur la Quadro | Une étape sur le processeur | Au total |
|---|---|---|---|---|
| Wan 2.2 5B Turbo, 4 étapes, CStudio | 832 × 480, 25 images | sans objet | 145 à 162 s | 10 min 40 s environ |
| Wan 2.2 5B Turbo, 4 étapes, stable-diffusion.cpp | 832 × 480, 25 images | 262 s | 261 s | 18 min environ |
| LingBot-Video 30B, 8 étapes | 480 × 272, 17 images | 189 à 197 s | non mesuré | 26 min, scénario non compris |
| LingBot-Video 30B, 8 étapes | 480 × 272, 25 images | 290 s | 317 s | 45 min environ |

- Wan avec notre moteur, comparé à stable-diffusion.cpp sur les mêmes entrées, 5 images : une étape en 30 s au lieu de 70, demande lue en 12 s au lieu de 52. Le texte et le passage en images sont identiques à l'arrondi près. Une étape s'écarte de 1 à 2 %, à cause du calcul en entiers.
- Pendant ce calcul, configmam a occupé 3,9 Go au plus, et il restait 3,5 Go de RAM libre au plus bas.
- Une vidéo partie d'une image, coupée de force pendant la deuxième étape puis reprise, s'est terminée sans défaut visible.
- LingBot-Video lit 16,8 Go sur le SSD à chaque étape. Relevés pendant ce calcul : 1,0 à 1,2 Go de RAM et 1,5 Go de mémoire vidéo.
- Il restait 1,4 à 2,4 Go de RAM libre sur le PC pendant les essais avec stable-diffusion.cpp.
- Le téléchargement compressé des 60,3 Go a pris 93 min, à la vitesse de la connexion.
- Premier lancement rejoué avec un dossier vierge et la version installée : carte reconnue, disque le plus rapide choisi, moteur Vulkan de 29 Mo téléchargé et prêt en moins de 20 s.
- Gemma 3 1B, installé dans Ollama et CStudio en cochant les deux cases : un seul téléchargement, et la même réponse juste dans les deux logiciels.
- Une suite de 3 s en trois passages, avec arrêt forcé et pause au milieu, s'est terminée sans coupure visible. Elle s'assombrissait ; la correction d'exposition ajoutée depuis a été vérifiée sur ces images, pas encore sur une nouvelle suite.

Musique et bruitages (`cstudio/src/tune.rs`), huit étapes, même texte et même graine, ouverture des modèles comprise :

| Durée du son | sa3.cpp sur la Quadro | sa3.cpp sur le processeur | CStudio, processeur, quatre fils | Pic de mémoire de CStudio |
|---|---|---|---|---|
| Bruitage, 5 s | 20 s | non mesuré | 9 s | non mesuré |
| Musique, 10 s | 24,5 s | 29,9 s | 12 à 14 s | 461 Mo |
| Musique, 30 s | 44 s | non mesuré | 25,5 s | 474 Mo |
| Musique, 2 min | 125 s | non mesuré | 92 s | 537 Mo |

- Même son que sa3.cpp sur la carte : les fichiers de musique de 10 s et de 2 min diffèrent de moins de 0,02 %. L'ordre des calculs a été repris du code de sa3.cpp (MIT).
- Un téléchargement ou un autre calcul en même temps peut doubler ces durées.
- Une carte de 5 Go et plus garde sa3.cpp jusqu'à 2 min : c'est un choix prudent, non mesuré. Au-delà, notre moteur prend le relais.

Lecture naturelle (`cstudio/src/speak.rs`, `timbre.rs`, `script.rs`), processeur, quatre fils :

- 0,41 à 0,47 seconde de calcul par seconde de son, premier son après 0,5 s, moteur seul. Le programme d'origine demande 1,09 seconde sur la même machine.
- Dans l'application, modèle déjà chargé : première parole 1,0 à 1,4 s après le clic. Le modèle se charge pendant que tu écris.
- 12 406 caractères, dix chapitres avec émotions : 16 min 01 s de son en 10 min 13 s. Retranscrit par Whisper base, tout le texte est là et dans l'ordre ; un mot sur dix diffère, surtout des homophones et des accords.
- L'empreinte d'une voix se calcule une fois, puis reste à côté de l'enregistrement.
- Les nombres, dates, heures, prix, unités et abréviations courantes sont écrits en toutes lettres avant la lecture, en français seulement. Dans les autres langues, le modèle les lit seul.
- « Louise » et « Armand » sont dérivées de la seule voix française livrée avec le modèle. Les voix étrangères gardent un accent.
- Conversation à voix haute avec Bonsai 2 4B, Whisper et la voix Louise : réponse commencée 3,9 s après la fin de la question.

Chansons (`cstudio/src/sing.rs`), processeur, quatre fils :

- ACE-Step 1.5, 30 s de rap en français, 8 étapes : 157 s.
- Ta voix à la place de celle du modèle : séparation, changement de voix et mixage compris, 827 s pour 30 s de chanson, création comprise, avec une compilation en même temps.
- Whisper base ne retrouve qu'une partie des paroles chantées en français : l'articulation varie d'un essai à l'autre. « Une autre version » relance avec une autre mélodie.
- YuE2 3B avec audio.cpp, processeur : 1 061 s pour 29 s de chanson pop, presque sept fois plus que notre moteur avec ACE-Step pour la même durée.

Morceaux longs, jusqu'à dix minutes :

- Le modèle compose 2 min d'un seul tenant. Au-delà, le morceau se fait par passages de 90 s : chacun réécoute les 20 dernières secondes, et on lui annonce la durée qui reste pour qu'il ne conclue pas trop tôt.
- Après chaque passage, le moteur cherche un silence de plus d'une seconde et demie. S'il en trouve un avant la fin, il coupe avant et recompose la suite, quatre fois au plus.
- Le morceau reste sous sa forme interne d'un bout à l'autre : aucun aller-retour par un codeur, aucun collage.
- Cette forme est gardée dans le fichier WAV, dans une section que les lecteurs ignorent (11 Ko par seconde de son). C'est elle qui permet « Prolonger » : le début du nouveau fichier est identique, échantillon par échantillon. Un son retravaillé dans un autre logiciel perd cette section et ne peut plus être prolongé. Même chose pour les morceaux créés par sa3.cpp ou par une version plus ancienne.
- 3 min de guitare et piano à 90 battements par minute : 174 s de calcul, 16 étapes, un seul essai.
- 10 min du même style : 1 247 s de calcul, en priorité basse et avec d'autres logiciels ouverts, pic de mémoire de 728 Mo, aucun silence de plus d'une seconde avant le fondu final.

Les modèles Stable Audio 3 suivent la [licence communautaire de Stability AI](https://huggingface.co/stabilityai/stable-audio-3-small-music/blob/main/LICENSE.md) : gratuits pour un usage personnel, inscription demandée pour un usage commercial. Powered by Stability AI.

## Plusieurs modèles à la fois

Réglages de CStudio, **Modèles à la fois** : 1 au départ, jusqu'à 4. Avec 1, le moteur consacre tout le processeur à un seul modèle, comme avant.

Avec 2 ou plus, chaque modèle garde sa place en mémoire et sa lecture de la discussion. Deux modèles de notre moteur calculent à tour de rôle, un token chacun ; un modèle confié à llama.cpp tourne à côté. Si la mémoire manque, le modèle inutilisé depuis le plus longtemps sort. Une demande pour un modèle absent attend une place libre, dans l'ordre d'arrivée.

Mesuré avec Bonsai 2 4B et Qwen2.5-Coder 3B, deux places :

| Demande | Seul | En même temps que l'autre |
|---|---|---|
| Bonsai 2 4B, notre moteur | 5,1 s | 6,6 s |
| Qwen2.5-Coder 3B, llama.cpp | 5,6 s | 10,3 s |

Trois places, trois réponses de 60 tokens demandées au même instant :

| Modèle | Seul | Les trois ensemble |
|---|---|---|
| Bonsai 2 4B, notre moteur | 14,3 tokens/s | 5,8 tokens/s |
| Une copie de Bonsai 2 4B, notre moteur | 14,9 tokens/s | 5,9 tokens/s |
| Qwen2.5-Coder 3B, llama.cpp | 12,2 tokens/s | 6,0 tokens/s |

Un moteur sert toutes les fenêtres : configmam et les outils de code ouverts dans des terminaux. Il s'arrête avec le dernier.

## Outils de code

L'outil de CStudio a sa propre page : [CODE.md](CODE.md). Les autres se branchent depuis l'onglet Connexions.

Essayés avec Bonsai 2 4B sur la machine de référence. Claude Code et DeepSeek Harness avec les réglages de la 1.6.1, opencode avec ceux d'avant :

| Outil | Résultat | Première question | Suivantes |
|---|---|---|---|
| Claude Code 2.1.358 | Lit un fichier et l'explique, le modifie, l'exécute et résume son travail : justes | 1 à 2 min | 15 à 50 s, une modification en 40 s à 1 min 50 s |
| DeepSeek Harness 0.2.2 (application de bureau) | Se présente, puis liste le dossier : justes | 2 min 8 s | 10 s |
| Codex 0.166 | Choisit la bonne commande. Lancé sans fenêtre, il la refuse lui-même ; tâche complète non revue depuis la 1.6.1 | non mesurée | 25 à 50 s |
| opencode 1.19 | 2 réponses justes sur 4 essais, les autres incomplètes ou mal formées | 6 min environ | 8 à 14 s |

La première question sert surtout à lire les consignes de l'outil. CStudio garde cette lecture sur le disque : les questions suivantes répondent bien plus vite. configmam allège aussi ces consignes : DeepSeek Harness passe de 12 200 à 2 500 tokens, Codex de 6 700 à 1 900. DeepSeek Harness ouvre toujours son propre dossier : choisis le tien avec « Add workspace ». Un modèle de 4 milliards de paramètres reste irrégulier sur les tâches longues.

## Modèles en ligne

Fermés par défaut. Ils s'ouvrent dans Réglages, carte « Modèles en ligne ». Tu y colles une clé créée sur le site du fournisseur, puis tu coches les modèles voulus. Ils apparaissent alors dans Discuter, Code, Benchmark et Connexions, sous « En ligne, payants ». Pour les créations, un choix « Sur ce PC » ou « Par API » s'affiche en haut d'Images, Vidéos, Musique et Voix.

| Usage | Fournisseurs |
|---|---|
| Discuter et coder | DeepSeek, Claude, OpenAI, OpenRouter, Venice, Qwen, Kimi, Mistral, Gemini, Groq, Grok, et tout service qui parle le langage d'OpenAI |
| Images | OpenAI, Venice, fal.ai, kie.ai |
| Vidéos | Venice, fal.ai, kie.ai, Seedance |
| Musique | Venice, fal.ai, kie.ai |
| Voix | OpenAI, Venice, fal.ai, kie.ai |

### Ce qui part, ce qui reste

- Tout passe par une seule sortie, dans le serveur local. Fermée, elle ne lit même pas les clés ; la fermer pendant une réponse coupe la connexion.
- Avant l'envoi, CStudio cherche les noms, e-mails, téléphones, adresses, dossiers personnels, cartes et comptes bancaires, numéros d'identité, dates de naissance, mots de passe, clés et adresses réseau. Il met à la place des repères comme `CACHE_NOM_1`, et les remet dans la réponse et dans les commandes des outils de code. Si cette recherche échoue, rien ne part.
- Tu ajoutes tes propres mots à cacher, et tu retires ceux qui ne devaient pas l'être.
- Les images que tu joins restent sur le PC, sauf si tu permets leur envoi. Leur date, leur lieu et le modèle d'appareil sont alors retirés, mais pas ce qu'elles montrent.
- Pour une création, un repère serait dessiné ou lu à voix haute : si ta demande contient une donnée personnelle, rien ne part tant que tu n'as pas choisi.
- Les clés sont chiffrées par Windows, ou rangées dans le trousseau du Mac.
- Une copie du texte exact de chaque envoi reste sur ton PC. Elle se relit, s'efface et se désactive.

### Ce que CStudio ne peut pas cacher

Le fournisseur lit le sens de ta demande, connaît ton compte et voit ton adresse Internet. Un nom rare, un surnom ou une histoire reconnaissable peuvent passer. Chaque fournisseur a aussi ses propres règles : la carte dit, pour chacun, ce qu'il garde et s'il peut s'en servir pour l'entraînement.

### Dépense

La discussion entière repart à chaque question : une longueur maximale et une limite de tokens par jour bornent la dépense. La limite par jour ne compte pas les créations. Un modèle en ligne n'est jamais choisi à ta place, et CStudio Code ne lui envoie rien avant ta première demande.

### Ce qui a été vérifié

Le masquage, les protocoles et la fermeture ont été essayés avec de faux fournisseurs sur le PC de référence. Aucun essai n'a encore été fait avec un vrai compte.

## Limites

- LM Studio 0.4.32 : un modèle installé depuis CStudio y a été reconnu, chargé et a répondu juste. Essai fait une fois, avec un modèle de 1,9 Go partagé avec Ollama sans copie.
- Vitesse non comparée à Strata, faute d'une carte qu'il accepte.
- Se répartissent jusqu'au SSD : les modèles Qwen3 à experts (30B, 235B, 480B) et gpt-oss (20B, 120B). Les Qwen3 235B et 480B n'ont pas été essayés.
- Musique et bruitages : descriptions en anglais, instrumental seulement, dix minutes au plus (deux sans AVX2, donc sur Mac, où sa3.cpp fait la musique).
- Chansons et lecture naturelle : AVX2 nécessaire, donc pas encore sur Mac. Les images et les vidéos y passent par stable-diffusion.cpp.
- Images avec notre moteur : la famille Stable Diffusion 1.5 seulement.
- YuE2 : licence CC BY-NC 4.0, usage non commercial seulement.
- Vidéos : sans son. Sur un petit PC, compte dix minutes ou plus par seconde de vidéo. Wan 2.2 5B se dégrade nettement sous 832 × 480. LingBot-Video ne part pas d'une image et n'enchaîne pas les passages.
- Windows 10 et 11, et macOS en version initiale pour les Mac à puce Apple. Linux n'est pas pris en charge.
- macOS : les paquets officiels des moteurs sont arm64 ; les Mac Intel ne sont pas pris en charge pour l'instant. Les calculs NEON ne sont pas optimisés comme les calculs AVX2 de Windows.
- macOS : la transcription utilise whisper.cpp, installé avec Homebrew (`whisper-cli`) ; notre moteur de transcription exige AVX2. Les vidéos s'écrivent avec AVFoundation, livré avec macOS ; `ffmpeg` sert de repli.
- Les agents de code envoient des milliers de mots avant la première question. À 25 tokens/s de lecture, compte plusieurs minutes sur un petit PC.

## Règle

Aucun chiffre de vitesse sans mesure, avec la machine et le réglage.
