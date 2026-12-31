# Piloter configmam par API ou par MCP

Un programme, un script ou un agent IA peut se servir de configmam comme toi : regarder l'ordinateur, discuter avec tes modèles, créer des images et des sons, installer, ranger, libérer la mémoire. Il lui faut une clé, et la clé ne permet que ce que tu as choisi.

## Créer une clé

Page **API et agents**, bouton **Nouvelle clé**.

1. Donne-lui un nom. Une clé par programme ou par agent : tu peux en retirer une sans gêner les autres.
2. Choisis sa durée : 1 heure, 1 jour, 7, 30 ou 90 jours, un autre nombre de jours, ou toujours.
3. Choisis son rythme, en demandes par minute.
4. Choisis ses droits, avec un profil tout prêt ou un par un.

La clé s'affiche une seule fois. configmam n'en garde que l'empreinte : il ne peut pas te la remontrer. Ensuite, tu peux la mettre en pause, changer ses droits ou sa date, ou la supprimer. L'effet est immédiat.

## Les droits

Un droit sensible a trois réponses : **Non**, **Avec mon accord**, **Oui**. Avec « Avec mon accord », une fenêtre te montre l'action exacte et attend ta réponse. Sans réponse en deux minutes, c'est non.

| Droit | Ce qu'il ouvre | Sensible |
|---|---|---|
| Voir l'ordinateur | matériel, mémoire, logiciels ouverts et installés | |
| Ouvrir configmam | l'ouvrir s'il est fermé, changer de page, le fermer | |
| Discuter avec tes modèles | questions aux modèles de CStudio | |
| Se servir de tes modèles en ligne | les mêmes questions, à un modèle payant : la demande sort de l'ordinateur, données personnelles cachées. Sans effet si l'option est fermée | oui |
| Créer | images, vidéos, musiques, chansons, voix, transcriptions | |
| Lire tes discussions | tout l'historique de CStudio | oui |
| Lire tes fichiers | joindre un document, une image ou un son de l'ordinateur | oui |
| Ranger tes discussions | projets, noms, archives, suppression | oui |
| Changer les réglages de CStudio | modèle, mémoire, calcul, réponses ; jamais les dossiers | oui |
| Installer des modèles et des logiciels d'IA | téléchargements | oui |
| Supprimer des modèles | efface leurs fichiers | oui |
| Ouvrir d'autres logiciels | Ollama, LM Studio, agents de code | oui |
| Libérer la mémoire | machines virtuelles, WSL, démarrage automatique | oui |
| Fermer et arrêter des logiciels | travail non enregistré perdu | oui |
| Désinstaller des logiciels | et mettre leurs restes à la Corbeille | oui |

Aucune clé ne peut créer une autre clé, changer ses droits, ni lire le journal. Imiter une voix demande toujours ton accord à l'écran. Quand une action a besoin des droits d'administrateur, Windows ou macOS pose sa question comme d'habitude.

## Brancher un agent IA

configmam est un serveur MCP. La page donne la commande ou le texte exact, clé comprise, pour Claude Code, Codex et les autres agents. Pour Claude Code :

```
claude mcp add --env CONFIGMAM_CLE=cfm_… --transport stdio --scope user configmam -- "chemin\de\configmam.exe" --mcp
```

L'agent lance `configmam --mcp`, qui ouvre configmam au premier usage si la clé en a le droit. L'agent ne voit que les actions permises à sa clé.

Un client MCP qui parle HTTP peut aussi se connecter à `http://127.0.0.1:11600/mcp` avec l'en-tête `Authorization: Bearer cfm_…`. Versions du protocole : 2026-07-28, 2025-11-25, 2025-06-18, 2025-03-26 et 2024-11-05.

## Utiliser l'API HTTP

configmam doit être ouvert, et l'accès allumé. L'adresse est `http://127.0.0.1:11600` ; le port se change dans la page.

| Demande | Réponse |
|---|---|
| `GET /sante` | `{"app":"configmam"}`, sans clé |
| `GET /v1/moi` | les droits et la date d'expiration de la clé |
| `GET /v1/actions` | les actions permises, avec leurs paramètres |
| `POST /v1/actions/{nom}` | fait l'action ; paramètres en JSON dans le corps |
| `POST /mcp` | MCP |

```
curl.exe -H "Authorization: Bearer cfm_…" http://127.0.0.1:11600/v1/actions/etat_ordinateur -X POST
```

```python
import json, urllib.request

def configmam(action, **parametres):
    r = urllib.request.Request(
        f"http://127.0.0.1:11600/v1/actions/{action}",
        json.dumps(parametres).encode(),
        {"Authorization": "Bearer cfm_…", "Content-Type": "application/json"},
    )
    return json.load(urllib.request.urlopen(r, timeout=960))["resultat"]

t = configmam("creer_image", description="un phare sous l'orage", attendre=0)
print(configmam("attendre_tache", tache=t["tache"], secondes=600))
```

Une réussite rend `{"resultat": …}`. Un échec rend `{"erreur": {"code": …, "message": …}}` :

| Code HTTP | `code` | Sens |
|---|---|---|
| 400 | `demande`, `action` | demande illisible, paramètre faux, ou action impossible maintenant |
| 401 | `cle` | clé inconnue, en pause ou expirée |
| 403 | `droit`, `refus`, `origine` | droit manquant, refus à l'écran, ou demande venue d'ailleurs |
| 404 | `action`, `chemin` | n'existe pas |
| 429 | `rythme` | trop de demandes par minute |

## Les actions

`GET /v1/actions` donne le détail à jour.

**Ordinateur** : `mes_droits`, `etat_ordinateur`, `materiel`, `logiciels_installes`, `memoire`, `demarrage_automatique`, `ouvrir_page`, `fermer_configmam`, `fermer_logiciel`, `arreter_logiciel`, `desinstaller_logiciel`, `restes_logiciel`, `nettoyer_restes`, `logiciels_ia`, `ouvrir_logiciel`, `ouvrir_agent`, `eteindre_machine`, `rallumer_machine`, `arreter_wsl`, `changer_demarrage`.

**Discussions** : `modeles`, `discuter`, `lire_reponse`, `arreter_reponse`, `decharger_modele`, `discussions`, `lire_discussion`, `projets`, `ranger_discussions`, `enregistrer_projet`, `supprimer_projet`, `supprimer_discussions`.

**Créations** : `creer_image`, `creer_video`, `reprendre_video`, `creer_musique`, `ecrire_paroles`, `creer_chanson`, `voix`, `lire_a_voix_haute`, `creer_voix`, `transcrire`, `nettoyer_son`, `creations`, `voir_image`.

**Modèles et réglages** : `catalogue_modeles`, `chercher_huggingface`, `fichiers_huggingface`, `installer_modele`, `installer_logiciel`, `supprimer_modele`, `reglages`, `changer_reglages`.

**Tâches** : `taches`, `attendre_tache`, `arreter_tache`. Une action longue rend une tâche. Elle attend 45 secondes avant de répondre, puis l'action continue seule. Le texte d'une transcription et les paroles écrites ne sont rendus qu'à la clé qui les a demandés.

## Ce qui protège l'ordinateur

- L'accès est éteint tant que tu ne l'allumes pas, et n'écoute que cette machine (`127.0.0.1`).
- Une page web ouverte dans ton navigateur est refusée : l'en-tête `Origin` étranger et un `Host` inconnu ferment la porte avant même la clé.
- La clé ne voyage jamais dans une adresse.
- Une création de CStudio est lisible par la clé qui crée ; tout autre fichier demande le droit « Lire tes fichiers ». Les chemins réseau sont refusés, et les données de configmam ne se lisent pas par ce droit.
- Les restes d'un logiciel ne se retirent que par leur numéro, après avoir été montrés, et vont à la Corbeille.
- Le journal garde les 300 dernières demandes : la clé, l'action, et le refus ou l'erreur. Pas le contenu des discussions.

## Ce que les droits ne font pas

- Ils limitent ce qui passe par configmam. Un agent à qui tu donnes aussi un terminal peut agir sans passer par configmam.
- Un programme qui tourne sous ton compte peut lire ce que ton compte lit, y compris la clé que tu as collée dans la configuration d'un agent. Donne une durée aux clés.
- Le serveur de modèles de CStudio (port 11500) reste ouvert sans clé aux programmes de cette machine, comme Ollama ou LM Studio.
