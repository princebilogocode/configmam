# CStudio

L'onglet de configmam qui fait tourner des IA en local, y compris des modèles plus gros que la mémoire du PC.

## Pour qui

Les PC ordinaires : sans carte graphique, ou avec une petite. Machine de référence : i7-6820HQ, 16 Go de RAM, Quadro M1000M 2 Go, SSD SATA. Strata y est impossible (il demande une GTX 10 et 6 Go de VRAM).

## Deux familles de moteurs

| Moteur | Quand | D'où |
|---|---|---|
| **Moteur CStudio** (crate `cstudio`, Rust) | Modèles à experts (MoE) qui dépassent la mémoire libre | Notre code |
| **llama.cpp** | Tous les autres modèles de texte, la vision | Binaire officiel MIT, choisi selon la carte |
| **stable-diffusion.cpp** | Images | Binaire officiel MIT |
| **sherpa-onnx** | Voix et transcription | Binaire officiel Apache-2.0 |

## Moteur CStudio : les idées

Un modèle à experts (MoE) ne lit que quelques experts par mot. Le moteur est écrit de zéro, autour de cette propriété et des petits PC.

1. **Précision progressive.** Chaque expert 4 bits est rangé en deux couches de 2 bits : l'ébauche (bits forts) et le détail (bits faibles). Ébauche + détail = poids d'origine, au bit près. L'ébauche seule pèse 55 %. Un expert peut donc être absent, en ébauche, ou complet.
2. **Ébaucher puis vérifier.** Le modèle propose quelques mots avec les seules ébauches en mémoire, puis les vérifie en un passage complet. Le SSD est lu une fois pour plusieurs mots, et le texte produit est celui du modèle complet.
3. **Deux SSD à la fois.** Si le PC en a deux, les détails peuvent être répartis sur les deux.
4. **Popularité apprise.** Les experts les plus demandés montent d'étage (SSD, RAM, VRAM). L'ordre est enregistré pour le démarrage suivant.
5. **Mémoire élastique.** Le cache rend de la mémoire dès que Windows ou un autre logiciel en a besoin : il retire d'abord des détails, puis des ébauches.
6. **PC utilisable.** Priorité basse, un fil par cœur physique, fils endormis pendant les lectures.

Deux modes : **Fidèle** (résultat identique au modèle complet) et **Fluide** (un expert froid peut répondre avec son ébauche, sans attendre le SSD).

Étudié pour comparaison : [Strata](https://github.com/Niko1221/Strata) (MIT), aucun code repris. Formats d'entrée : GGUF de [ggml](https://github.com/ggml-org/ggml) (MIT).

## Règle

Aucun chiffre de vitesse sans mesure, avec la machine et la commande.
