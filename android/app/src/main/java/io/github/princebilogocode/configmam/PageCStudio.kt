package io.github.princebilogocode.configmam

import android.content.ClipData
import android.text.format.DateUtils
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Slider
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.toClipEntry
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch

/** Trois usages, un seul moteur : discuter, lire à voix haute, dessiner. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PageCStudio(mode: String, changer: (String) -> Unit, versModeles: () -> Unit) = Column(Modifier.fillMaxSize()) {
    val vue = LocalView.current
    // L'écran reste allumé pendant un calcul : en veille, Android le ralentit fortement.
    DisposableEffect(Etat.occupe) {
        vue.keepScreenOn = Etat.occupe
        onDispose { vue.keepScreenOn = false }
    }
    val modes = listOf("texte" to "Discuter", "voix" to "Voix", "image" to "Images")
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth().padding(16.dp, 8.dp)) {
        modes.forEachIndexed { i, (id, nom) -> SegmentedButton(mode == id, { changer(id) }, SegmentedButtonDefaults.itemShape(i, modes.size), icon = {}) { Text(nom) } }
    }
    when (mode) {
        "voix" -> PageVoix(versModeles)
        "image" -> PageImages(versModeles)
        else -> PageDiscussion(versModeles)
    }
}

@Composable
private fun PageDiscussion(versModeles: () -> Unit) {
    var historique by rememberSaveable { mutableStateOf(false) }
    var reglages by rememberSaveable { mutableStateOf(false) }
    val direct = Etat.direct
    if (historique) {
        BackHandler { historique = false }
        return Historique { historique = false }
    }
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.fillMaxWidth().padding(4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton({ historique = true }) { Dessin(Icones.Liste, "Discussions enregistrées") }
            Box(Modifier.weight(1f)) { ChoixModele(versModeles) }
            IconButton({ reglages = true }) { Dessin(Icones.Reglages, "Réglages de la réponse") }
            IconButton({ Etat.nouvelle() }, enabled = direct == null) { Dessin(Icones.Plus, "Nouvelle discussion") }
        }
        val messages = Etat.ouverte?.messages.orEmpty()
        when {
            Etat.installes("texte").isEmpty() -> Accueil(Modifier.weight(1f), "Une IA dans ton téléphone", "Elle répond sans connexion et rien ne sort de l'appareil. Il faut d'abord installer un modèle.") {
                Button(versModeles) { Text("Choisir un modèle") }
            }
            messages.isEmpty() && direct == null -> Accueil(Modifier.weight(1f), "Pose ta question", "La réponse se calcule ici, même en mode avion.") {}
            // À l'envers : la liste reste collée en bas pendant que la réponse s'écrit.
            else -> LazyColumn(Modifier.weight(1f).fillMaxWidth(), reverseLayout = true, contentPadding = PaddingValues(16.dp, 8.dp), verticalArrangement = Arrangement.spacedBy(14.dp, Alignment.Bottom)) {
                if (direct != null) item("direct") { EnDirect(direct) }
                items(messages.indices.reversed().toList(), key = { it }) { UnMessage(messages[it]) }
            }
        }
        if (Etat.installes("texte").isNotEmpty()) Saisie(direct != null)
    }
    if (reglages) FeuilleReglages { reglages = false }
}

@Composable
fun Accueil(modifier: Modifier, titre: String, texte: String, action: @Composable () -> Unit) =
    Column(modifier.fillMaxWidth().padding(28.dp), verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically)) {
        Text(titre, style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.SemiBold)
        Text(texte, style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
        action()
    }

@Composable
private fun ChoixModele(versModeles: () -> Unit) {
    var ouvert by remember { mutableStateOf(false) }
    TextButton({ if (Etat.installes("texte").isEmpty()) versModeles() else ouvert = true }, enabled = !Etat.occupe) {
        Text(Etat.choisi("texte")?.nom ?: "Aucun modèle", Modifier.weight(1f, fill = false), maxLines = 1, overflow = TextOverflow.Ellipsis, fontWeight = FontWeight.SemiBold)
        Dessin(Icones.Bas, null, 18.dp)
    }
    DropdownMenu(ouvert, { ouvert = false }) {
        Etat.installes("texte").forEach { m ->
            DropdownMenuItem({ Text(m.nom, fontWeight = if (m.id == Etat.choisi("texte")?.id) FontWeight.Bold else FontWeight.Normal) }, {
                ouvert = false
                Etat.regler("modele", m.id)
            })
        }
        DropdownMenuItem({ Text("Gérer les modèles") }, {
            ouvert = false
            versModeles()
        })
    }
}

@Composable
private fun Saisie(occupe: Boolean) {
    var texte by rememberSaveable { mutableStateOf("") }
    Row(Modifier.fillMaxWidth().padding(12.dp, 8.dp), verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        OutlinedTextField(texte, { texte = it }, Modifier.weight(1f), placeholder = { Text("Ton message") }, maxLines = 6, shape = RoundedCornerShape(24.dp))
        if (occupe) FilledIconButton({ Etat.arreter() }, Modifier.size(56.dp)) { Dessin(Icones.Arreter, "Arrêter la réponse") }
        else FilledIconButton({
            Etat.demander(texte)
            texte = ""
        }, Modifier.size(56.dp), enabled = texte.isNotBlank() && !Etat.occupe) { Dessin(Icones.Envoyer, "Envoyer") }
    }
}

@Composable
private fun UnMessage(m: Message) {
    if (m.deMoi) return Box(Modifier.fillMaxWidth(), Alignment.CenterEnd) {
        SelectionContainer {
            Text(m.texte, Modifier.widthIn(max = 320.dp).clip(RoundedCornerShape(20.dp, 20.dp, 4.dp, 20.dp)).background(MaterialTheme.colorScheme.primaryContainer).padding(14.dp, 10.dp), color = MaterialTheme.colorScheme.onPrimaryContainer)
        }
    }
    val presse = LocalClipboard.current
    val portee = rememberCoroutineScope()
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (m.reflexion.isNotEmpty()) Reflexion(m.reflexion)
        SelectionContainer { TexteMisEnForme(m.texte) }
        Row(verticalAlignment = Alignment.CenterVertically) {
            IconButton({ portee.launch { presse.setClipEntry(ClipData.newPlainText("Réponse", m.texte).toClipEntry()) } }) { Dessin(Icones.Copier, "Copier la réponse", 18.dp) }
            if (m.vitesse > 0) Text(vitesse(m.vitesse), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
private fun EnDirect(d: Direct) = Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
    if (d.reflexion.isNotEmpty()) Reflexion(d.reflexion, d.texte.isEmpty())
    if (d.texte.isNotEmpty()) TexteMisEnForme(d.texte)
    val etape = when {
        d.phase == "chargement" -> "Chargement du modèle"
        d.phase == "lecture" -> "Lecture de la question, ${(d.lu * 100).toInt()} %"
        d.texte.isEmpty() -> "Réflexion"
        else -> null
    }
    if (etape != null) Text(etape, Modifier.semantics { liveRegion = LiveRegionMode.Polite }, color = MaterialTheme.colorScheme.onSurfaceVariant)
    else if (d.vitesse > 0) Text(vitesse(d.vitesse), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

@Composable
private fun Reflexion(texte: String, enCours: Boolean = false) {
    var ouverte by rememberSaveable { mutableStateOf(false) }
    Column {
        TextButton({ ouverte = !ouverte }) { Text(if (ouverte) "Masquer la réflexion" else "Voir la réflexion") }
        if (ouverte || enCours) Text(if (ouverte) texte else texte.takeLast(220).trim(), style = MaterialTheme.typography.bodyMedium, fontStyle = FontStyle.Italic, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** Titres, listes, gras et code : ce que les petits modèles écrivent vraiment. */
@Composable
private fun TexteMisEnForme(texte: String) = Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
    val couleurs = MaterialTheme.colorScheme
    texte.split("```").forEachIndexed { i, bloc ->
        if (i % 2 == 1) {
            val code = bloc.substringAfter('\n', bloc).trimEnd()
            Box(Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).background(couleurs.surfaceVariant).horizontalScroll(rememberScrollState()).padding(12.dp)) {
                Text(code, fontFamily = FontFamily.Monospace, fontSize = 13.sp)
            }
        } else bloc.trim('\n').split(Regex("\n\\s*\n")).filter { it.isNotBlank() }.forEach { p ->
            val titre = p.startsWith("#")
            Text(
                buildAnnotatedString {
                    p.lines().forEachIndexed { n, l ->
                        if (n > 0) append('\n')
                        val puce = Regex("^(\\s*)[*-]\\s+").find(l)
                        if (puce != null) append(puce.groupValues[1] + "•  ")
                        val reste = if (puce != null) l.substring(puce.range.last + 1) else if (titre) l.trimStart('#', ' ') else l
                        Regex("\\*\\*(.+?)\\*\\*|`([^`]+)`").let { r ->
                            var ici = 0
                            r.findAll(reste).forEach { t ->
                                append(reste.substring(ici, t.range.first))
                                if (t.groupValues[1].isNotEmpty()) withStyle(SpanStyle(fontWeight = FontWeight.Bold)) { append(t.groupValues[1]) }
                                else withStyle(SpanStyle(fontFamily = FontFamily.Monospace, background = couleurs.surfaceVariant)) { append(t.groupValues[2]) }
                                ici = t.range.last + 1
                            }
                            append(reste.substring(ici))
                        }
                    }
                },
                style = if (titre) MaterialTheme.typography.titleMedium else MaterialTheme.typography.bodyLarge,
            )
        }
    }
}

@Composable
private fun Historique(fermer: () -> Unit) {
    var aEffacer by remember { mutableStateOf<Entree?>(null) }
    Column(Modifier.fillMaxSize()) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Titre("Discussions", Modifier.weight(1f))
            TextButton(fermer, Modifier.padding(end = 8.dp)) { Text("Fermer") }
        }
        if (Etat.discussions.isEmpty()) Text("Tes discussions apparaîtront ici. Elles restent sur ce téléphone.", Modifier.padding(20.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
        LazyColumn {
            items(Etat.discussions, key = { it.id }) { d ->
                Row(Modifier.fillMaxWidth().clickable {
                    Etat.ouvrir(d.id)
                    fermer()
                }.padding(start = 20.dp, end = 8.dp, top = 6.dp, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(d.titre, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyLarge)
                        Text(if (System.currentTimeMillis() - d.quand < 60_000) "À l'instant" else DateUtils.getRelativeTimeSpanString(d.quand).toString(), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    IconButton({ aEffacer = d }) { Dessin(Icones.Effacer, "Effacer ${d.titre}", 20.dp) }
                }
            }
        }
    }
    aEffacer?.let { d ->
        Confirmer("Effacer cette discussion ?", "« ${d.titre} » sera effacée de ce téléphone.", "Effacer", { aEffacer = null }) { Etat.effacer(d.id) }
    }
}

@Composable
fun Confirmer(titre: String, texte: String, action: String, fermer: () -> Unit, oui: () -> Unit) = AlertDialog(
    onDismissRequest = fermer,
    title = { Text(titre) },
    text = { Text(texte) },
    confirmButton = {
        TextButton({
            fermer()
            oui()
        }) { Text(action) }
    },
    dismissButton = { TextButton(fermer) { Text("Annuler") } },
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FeuilleReglages(fermer: () -> Unit) {
    val r = Etat.reglages
    var consignes by rememberSaveable { mutableStateOf(r.consignes) }
    var temperature by remember { mutableFloatStateOf(r.temperature.toFloat()) }
    var longueur by remember { mutableFloatStateOf(r.longueur.toFloat()) }
    ModalBottomSheet({
        Etat.regler("consignes", consignes)
        fermer()
    }, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 24.dp).navigationBarsPadding().padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text("Réglages de la réponse", style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
            OutlinedTextField(consignes, { consignes = it }, Modifier.fillMaxWidth().padding(vertical = 8.dp), label = { Text("Consignes permanentes") }, placeholder = { Text("Réponds toujours en français, en peu de mots.") }, minLines = 2, maxLines = 6)
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("Réfléchir avant de répondre")
                    Text("Souvent plus juste, nettement plus long.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                Switch(r.reflechir, { Etat.regler("reflechir", it) })
            }
            Ligne("Créativité", "%.1f".format(temperature))
            Slider(temperature, { temperature = it }, onValueChangeFinished = { Etat.regler("temperature", Math.round(temperature * 10) / 10.0) }, valueRange = 0f..1.5f, steps = 14)
            Ligne("Longueur maximale", "${longueur.toInt()} tokens")
            Slider(longueur, { longueur = it }, onValueChangeFinished = { Etat.regler("longueur", longueur.toInt()) }, valueRange = 256f..4096f, steps = 14)
        }
    }
}
