package io.github.princebilogocode.configmam

import android.graphics.BitmapFactory
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

private val formes = listOf("Carré", "Portrait", "Paysage")
private val grandeurs = listOf("Rapide", "Détaillée")

/** Des multiples de 64, autour de la taille que ces modèles ont apprise. */
private fun cotes(forme: Int, grandeur: Int): Pair<Int, Int> {
    val (petit, grand) = if (grandeur == 0) 320 to 448 else 448 to 576
    return when (forme) {
        1 -> petit to grand
        2 -> grand to petit
        else -> if (grandeur == 0) 384 to 384 else 512 to 512
    }
}

@Composable
fun PageImages(versModeles: () -> Unit) {
    if (Etat.choisi("image") == null) return Accueil(Modifier.fillMaxSize(), "Dessine avec des mots", "Décris une image et ton téléphone la crée, sans connexion. Il faut d'abord installer un modèle d'images.") { Button(versModeles) { Text("Choisir un modèle d'images") } }
    val clavier = LocalFocusManager.current
    var texte by rememberSaveable { mutableStateOf("") }
    var forme by rememberSaveable { mutableIntStateOf(0) }
    var grandeur by rememberSaveable { mutableIntStateOf(0) }
    var ouverte by rememberSaveable { mutableStateOf<String?>(null) }
    val travail = Etat.travail?.takeIf { it.genre == "image" }
    Etat.creations.find { it.fichier == ouverte }?.let { return Vue(it) { ouverte = null } }
    LazyVerticalGrid(GridCells.Adaptive(150.dp), Modifier.fillMaxSize(), contentPadding = PaddingValues(16.dp, 4.dp, 16.dp, 20.dp), verticalArrangement = Arrangement.spacedBy(10.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        item("demande", { GridItemSpan(maxLineSpan) }) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(texte, { texte = it.take(1_000) }, Modifier.fillMaxWidth(), placeholder = { Text("Un renard roux dans une forêt enneigée, lumière du matin") }, minLines = 2, maxLines = 6)
                if (Etat.choisi("texte") == null) Text("Décris l'image en anglais, ou installe un modèle de texte : il traduira pour toi.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Choix(formes[forme], formes, forme, Modifier.weight(1f)) { forme = it }
                    Choix(grandeurs[grandeur], grandeurs, grandeur, Modifier.weight(1f)) { grandeur = it }
                }
                if (travail != null) {
                    Avancement(travail)
                    val vue = image(travail.apercu.takeIf { travail.vue > 0 }, travail.vue)
                    if (vue != null) Image(vue, "Aperçu de l'image en cours", Modifier.fillMaxWidth().aspectRatio(vue.width.toFloat() / vue.height).clip(RoundedCornerShape(16.dp)), contentScale = ContentScale.Crop)
                } else Button({
                    clavier.clearFocus()
                    val (l, h) = cotes(forme, grandeur)
                    Etat.peindre(texte.trim(), l, h) { ouverte = it.fichier }
                }, Modifier.fillMaxWidth(), enabled = texte.isNotBlank() && !Etat.occupe) { Text("Dessiner") }
            }
        }
        items(Etat.creations.filter { it.genre == "image" }, key = { it.fichier }) { x ->
            Box(Modifier.fillMaxWidth().aspectRatio(1f).clip(RoundedCornerShape(12.dp)).clickable { ouverte = x.fichier }) {
                image(x.chemin)?.let { Image(it, x.texte, Modifier.fillMaxSize(), contentScale = ContentScale.Crop) }
            }
        }
    }
}

/** Lit une image hors du fil de l'écran. `tour` change quand le même fichier a été réécrit. */
@Composable
private fun image(chemin: String?, tour: Int = 0): ImageBitmap? {
    val i by produceState<ImageBitmap?>(null, chemin, tour) {
        // Un aperçu relu pendant son écriture est illisible : on garde le précédent.
        val lue = withContext(Dispatchers.IO) { chemin?.let(BitmapFactory::decodeFile)?.asImageBitmap() }
        if (lue != null) value = lue
    }
    return i
}

@Composable
private fun Vue(x: Creation, fermer: () -> Unit) {
    val c = LocalContext.current
    var aJeter by rememberSaveable { mutableStateOf(false) }
    BackHandler(onBack = fermer)
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp, 0.dp, 16.dp, 20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            TextButton(fermer) { Text("Retour") }
            Box(Modifier.weight(1f))
            if (copiePossible) IconButton({ garder(c, x) }) { Dessin(Icones.Garder, "Enregistrer dans la galerie") }
            IconButton({ partager(c, x) }) { Dessin(Icones.Partager, "Partager") }
            IconButton({ aJeter = true }) { Dessin(Icones.Effacer, "Effacer") }
        }
        image(x.chemin)?.let { Image(it, x.texte, Modifier.fillMaxWidth().aspectRatio(it.width.toFloat() / it.height).clip(RoundedCornerShape(16.dp))) }
        Text(x.texte, style = MaterialTheme.typography.bodyLarge)
        if (x.traduit.isNotEmpty()) Text("Traduit pour le modèle : ${x.traduit}", color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text("${x.detail}, en ${duree(x.calcul)}", color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    if (aJeter) Confirmer("Effacer cette image ?", "Elle sera effacée de configmam. Une copie déjà enregistrée dans la galerie reste.", "Effacer", { aJeter = false }) {
        fermer()
        Etat.jeter(x)
    }
}
