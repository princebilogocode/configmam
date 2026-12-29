package io.github.princebilogocode.configmam

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

@Composable
fun PageVoix(versModeles: () -> Unit) {
    if (Etat.choisi("voix") == null) return Accueil(Modifier.fillMaxSize(), "Fais lire tes textes", "Douze voix en six langues, avec des émotions. Tout se calcule dans le téléphone. Il faut d'abord installer une voix.") { Button(versModeles) { Text("Choisir une voix") } }
    val c = LocalContext.current
    val clavier = LocalFocusManager.current
    var texte by rememberSaveable { mutableStateOf("") }
    var humeur by rememberSaveable { mutableStateOf("") }
    var vitesse by rememberSaveable { mutableFloatStateOf(1f) }
    var aJeter by remember { mutableStateOf<Creation?>(null) }
    val travail = Etat.travail?.takeIf { it.genre == "voix" }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(16.dp, 4.dp, 16.dp, 20.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        item("demande") {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(texte, { texte = it.take(20_000) }, Modifier.fillMaxWidth(), placeholder = { Text("Écris ou colle le texte à lire") }, minLines = 4, maxLines = 10)
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    val voix = Etat.voix.find { it.first == Etat.reglages.voix } ?: Etat.voix.first()
                    Choix(voix.first, Etat.voix.map { "${it.first}, ${it.second}" }, Etat.voix.indexOf(voix), Modifier.weight(1f)) { Etat.regler("voix", Etat.voix[it].first) }
                    Choix(humeur.ifEmpty { "Ton naturel" }, listOf("Ton naturel") + Etat.humeurs, Etat.humeurs.indexOf(humeur) + 1, Modifier.weight(1f)) { humeur = if (it == 0) "" else Etat.humeurs[it - 1] }
                }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("Vitesse ${"%.1f".format(vitesse)}", Modifier.padding(end = 12.dp))
                    Slider(vitesse, { vitesse = it }, Modifier.weight(1f), valueRange = 0.6f..1.6f, steps = 9)
                }
                if (travail != null) Avancement(travail)
                else Button({
                    clavier.clearFocus()
                    Lecteur.arreter()
                    Etat.dire(texte.trim(), humeur, vitesse) { Lecteur.basculer(it) }
                }, Modifier.fillMaxWidth(), enabled = texte.isNotBlank() && !Etat.occupe) { Text("Lire à voix haute") }
            }
        }
        items(Etat.creations.filter { it.genre == "voix" }, key = { it.fichier }) { x ->
            Column(Modifier.fillMaxWidth().padding(top = 8.dp)) {
                HorizontalDivider(Modifier.padding(bottom = 10.dp))
                Text(x.texte, maxLines = 2, overflow = TextOverflow.Ellipsis)
                Text("${x.detail}, ${duree(x.duree)} de son créées en ${duree(x.calcul)}", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    val joue = Lecteur.fichier == x.fichier && Lecteur.joue
                    FilledTonalButton({ Lecteur.basculer(x) }) {
                        Dessin(if (joue) Icones.Pause else Icones.Lire, null, 18.dp)
                        Text(if (joue) "Pause" else "Écouter", Modifier.padding(start = 6.dp))
                    }
                    Spacer(Modifier.weight(1f))
                    if (copiePossible) IconButton({ garder(c, x) }) { Dessin(Icones.Garder, "Enregistrer dans Musique", 20.dp) }
                    IconButton({ partager(c, x) }) { Dessin(Icones.Partager, "Partager", 20.dp) }
                    IconButton({ aJeter = x }) { Dessin(Icones.Effacer, "Effacer", 20.dp) }
                }
            }
        }
    }
    aJeter?.let { x ->
        Confirmer("Effacer ce son ?", "Il sera effacé de configmam. Une copie déjà enregistrée dans Musique reste.", "Effacer", { aJeter = null }) {
            if (Lecteur.fichier == x.fichier) Lecteur.arreter()
            Etat.jeter(x)
        }
    }
}

@Composable
fun Choix(valeur: String, noms: List<String>, choisi: Int, modifier: Modifier = Modifier, prendre: (Int) -> Unit) = Box(modifier) {
    var ouvert by remember { mutableStateOf(false) }
    OutlinedButton({ ouvert = true }, Modifier.fillMaxWidth()) {
        Text(valeur.replaceFirstChar(Char::uppercase), Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
        Dessin(Icones.Bas, null, 18.dp)
    }
    DropdownMenu(ouvert, { ouvert = false }) {
        noms.forEachIndexed { i, nom ->
            DropdownMenuItem({ Text(nom.replaceFirstChar(Char::uppercase), fontWeight = if (i == choisi) FontWeight.Bold else FontWeight.Normal) }, {
                ouvert = false
                prendre(i)
            })
        }
    }
}
