package io.github.princebilogocode.configmam

import android.Manifest
import android.net.ConnectivityManager
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

/** `ouvrir` mène à la page qui se sert de ce genre de modèle. */
@Composable
fun PageModeles(ouvrir: (String) -> Unit) {
    val c = LocalContext.current
    val hf = HuggingFace
    var aRetirer by remember { mutableStateOf<Modele?>(null) }
    var aPayer by remember { mutableStateOf<Pair<Long, () -> Unit>?>(null) }
    var regarde by remember { mutableStateOf<Depot?>(null) }
    val fichier = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { it?.let(Etat::importer) }
    val annonces = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {}
    // Un gros téléchargement hors Wi-Fi se confirme.
    val payer = { octets: Long, suite: () -> Unit ->
        val lancer = {
            if (Build.VERSION.SDK_INT >= 33) annonces.launch(Manifest.permission.POST_NOTIFICATIONS)
            suite()
        }
        if (c.getSystemService(ConnectivityManager::class.java).isActiveNetworkMetered) aPayer = octets to lancer else lancer()
    }
    LaunchedEffect(Unit) { hf.ouvrir() }
    val liste = rememberLazyListState()
    LaunchedEffect(hf.genre) { liste.scrollToItem(0) }

    val ici = Etat.modeles.filter { it.genre == hf.sorte && (hf.sorte != "texte" || it.libre == (hf.genre == "libre")) && hf.mots.trim().split(' ').all { mot -> it.nom.contains(mot, ignoreCase = true) } }
    val (miens, autres) = ici.partition { it.installe || it.recu > 0 || it.origine != "catalogue" || it.id in Etat.arrivees }
    val conseilles = autres.filter { it.verdict != "trop" }.sortedByDescending { it.conseille }
    LazyColumn(Modifier.fillMaxSize(), liste, PaddingValues(bottom = 20.dp)) {
        item("titre") {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Titre("Modèles", Modifier.weight(1f))
                Text("${taille(c.filesDir.usableSpace)} libres", Modifier.padding(end = 20.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        item("recherche") { Recherche() }
        if (miens.isNotEmpty()) item("miens") { Section("Sur ton téléphone") }
        items(miens, key = { it.id }) { m -> Carte(m, { payer(m.taille - m.recu) { Telechargeur.lancer(c, m.id) } }, { aRetirer = m }) { Etat.utiliser(m); ouvrir(m.genre) } }
        if (conseilles.isNotEmpty()) item("conseilles") { Section("Conseillés pour ton téléphone") }
        items(conseilles, key = { it.id }) { m -> Carte(m, { payer(m.taille - m.recu) { Telechargeur.lancer(c, m.id) } }, { aRetirer = m }) { Etat.utiliser(m); ouvrir(m.genre) } }
        item("hf") { EnTeteHuggingFace() }
        items(hf.depots, key = { "hf:${it.id}" }) { d -> LigneDepot(d) { regarde = d } }
        item("fin") { FinHuggingFace() }
        item("fichier") {
            Column(Modifier.padding(20.dp, 16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Tu as déjà un modèle au format GGUF ? Il sera copié dans configmam.", color = MaterialTheme.colorScheme.onSurfaceVariant)
                val copie = Etat.copie
                OutlinedButton({ fichier.launch(arrayOf("*/*")) }, enabled = copie == null) { Text(if (copie == null) "Ajouter depuis un fichier" else "Copie, ${(copie.fait * 100).toInt()} %") }
            }
        }
    }
    regarde?.let { d -> FeuilleDepot(d, { regarde = null }, payer) }
    aRetirer?.let { m -> Confirmer("Retirer ${m.nom} ?", "Les fichiers seront effacés et rendront ${taille(if (m.installe) m.taille else m.recu)}. Tes discussions et tes créations restent.", "Retirer", { aRetirer = null }) { Etat.retirer(m.id) } }
    aPayer?.let { (n, suite) -> Confirmer("Télécharger sans Wi-Fi ?", "Il reste ${taille(n)} à recevoir. Ta connexion actuelle peut être décomptée de ton forfait.", "Télécharger", { aPayer = null }, suite) }
}

@Composable
private fun Section(texte: String) = Text(texte, Modifier.padding(start = 20.dp, end = 20.dp, top = 18.dp, bottom = 4.dp), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)

@Composable
private fun Recherche() {
    val clavier = LocalFocusManager.current
    var texte by rememberSaveable { mutableStateOf(HuggingFace.mots) }
    fun chercher(t: String) {
        texte = t
        HuggingFace.choisir(mots = t.trim())
    }
    Column {
        OutlinedTextField(
            texte, ::chercher, Modifier.fillMaxWidth().padding(horizontal = 16.dp),
            placeholder = { Text("Chercher un modèle", maxLines = 1) }, singleLine = true, shape = RoundedCornerShape(28.dp),
            leadingIcon = { Dessin(Icones.Chercher, null) },
            trailingIcon = { if (texte.isNotEmpty()) IconButton({ chercher("") }) { Dessin(Icones.Fermer, "Effacer la recherche", 20.dp) } },
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Search), keyboardActions = KeyboardActions(onSearch = { clavier.clearFocus() }),
        )
        Row(Modifier.horizontalScroll(rememberScrollState()).padding(16.dp, 6.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            HuggingFace.genres.forEach { (id, nom) -> FilterChip(HuggingFace.genre == id, { HuggingFace.choisir(genre = id) }, { Text(nom) }) }
        }
    }
}

@Composable
private fun EnTeteHuggingFace() {
    var ouvert by remember { mutableStateOf(false) }
    Column {
        Row(Modifier.padding(top = 10.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("Hugging Face", Modifier.weight(1f).padding(start = 20.dp), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            Box {
                TextButton({ ouvert = true }) {
                    Text(HuggingFace.tris.first { it.first == HuggingFace.tri }.second)
                    Dessin(Icones.Bas, "Changer le tri", 18.dp)
                }
                DropdownMenu(ouvert, { ouvert = false }) {
                    HuggingFace.tris.forEach { (id, nom) ->
                        DropdownMenuItem({ Text(nom, fontWeight = if (id == HuggingFace.tri) FontWeight.Bold else FontWeight.Normal) }, {
                            ouvert = false
                            HuggingFace.choisir(tri = id)
                        })
                    }
                }
            }
        }
        val limite = when (HuggingFace.genre) {
            "voix" -> "CStudio parle avec la famille ZONOS3 Mini. Les autres voix de Hugging Face ne fonctionnent pas encore ici."
            "image" -> "CStudio dessine avec la famille Stable Diffusion 1.5, la seule assez légère pour un téléphone."
            "libre" -> "Des modèles dont les refus ont été retirés. Ils peuvent répondre n'importe quoi : garde ton jugement."
            else -> null
        }
        if (limite != null) Text(limite, Modifier.padding(horizontal = 20.dp), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
private fun FinHuggingFace() = Column(Modifier.fillMaxWidth().padding(20.dp, 10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
    val hf = HuggingFace
    val gris = MaterialTheme.colorScheme.onSurfaceVariant
    when {
        hf.charge -> Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
            Text("Recherche sur Hugging Face", color = gris)
        }
        hf.panne != null -> {
            Text(hf.panne!!)
            OutlinedButton({ hf.relancer(0) }) { Text("Réessayer") }
        }
        else -> {
            if (hf.depots.isEmpty()) Text(if (hf.mots.isEmpty()) "Rien d'autre pour ce téléphone." else "Aucun modèle utilisable ici pour « ${hf.mots} ».")
            if (hf.ecartes > 0) Text("${hf.ecartes} autres masqués : trop gros pour ce téléphone, d'un format que CStudio ne lit pas encore, ou à accès restreint.", style = MaterialTheme.typography.bodySmall, color = gris)
            if (hf.suite != null) OutlinedButton({ hf.continuer() }) { Text("Voir plus de modèles") }
        }
    }
}

@Composable
private fun LigneDepot(d: Depot, ouvrir: () -> Unit) = Column(Modifier.fillMaxWidth().clickable(onClick = ouvrir).padding(20.dp, 10.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
    val gris = MaterialTheme.colorScheme.onSurfaceVariant
    Row {
        Text(d.nom, Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Medium)
        if (d.taille > 0) Text("≈ ${taille(d.taille)}", Modifier.padding(start = 12.dp), color = gris)
    }
    Text("${d.auteur}, ${compte(d.telechargements)} téléchargements, ${compte(d.aimes)} j'aime", style = MaterialTheme.typography.bodySmall, color = gris)
    if (d.verdict.isNotEmpty()) Verdict(d.verdict, false)
    if (d.fragile) Text("Très petit : il invente souvent.", style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.juste)
}

@Composable
private fun Verdict(verdict: String, conseille: Boolean) {
    val couleurs = MaterialTheme.colorScheme
    val (mot, couleur) = when (verdict) {
        "bien" -> (if (conseille) "Conseillé pour ce téléphone" else "À l'aise sur ce téléphone") to couleurs.bien
        "juste" -> "Juste en mémoire : ferme les autres applications" to couleurs.juste
        else -> "Trop gros pour ce téléphone" to couleurs.error
    }
    Text(mot, color = couleur, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
}

/** Les versions d'un dépôt que ce téléphone peut utiliser. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FeuilleDepot(d: Depot, fermer: () -> Unit, payer: (Long, () -> Unit) -> Unit) {
    val c = LocalContext.current
    var offres by remember { mutableStateOf<List<Offre>?>(null) }
    var panne by remember { mutableStateOf<String?>(null) }
    var prepare by remember { mutableStateOf(false) }
    LaunchedEffect(d.id) {
        try {
            offres = HuggingFace.offres(d)
        } catch (e: Refus) {
            panne = e.message
        }
    }
    val installer = { o: Offre ->
        payer(o.taille) {
            prepare = true
            Etat.faire {
                try {
                    HuggingFace.installer(c, o)
                    fermer()
                } catch (e: Refus) {
                    panne = e.message
                } finally {
                    prepare = false
                }
            }
        }
    }
    ModalBottomSheet(fermer, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 24.dp).navigationBarsPadding().padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(d.nom, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
            Text(d.id, color = MaterialTheme.colorScheme.onSurfaceVariant)
            panne?.let { Text(it, Modifier.padding(vertical = 8.dp), color = MaterialTheme.colorScheme.error) }
            val l = offres
            when {
                l == null && panne == null -> CircularProgressIndicator(Modifier.padding(vertical = 16.dp).size(24.dp), strokeWidth = 2.dp)
                l != null && l.isEmpty() -> Text("Ce dépôt n'a aucune version que CStudio puisse lancer sur ce téléphone.", Modifier.padding(vertical = 8.dp))
                l != null -> l.forEach { o ->
                    HorizontalDivider(Modifier.padding(vertical = 6.dp))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Text("${o.version.ifEmpty { o.nom }}, ${taille(o.taille)}", fontWeight = FontWeight.Medium)
                            Text(o.description, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            Verdict(o.verdict, o.conseille)
                        }
                        Spacer(Modifier.size(12.dp))
                        val present = Etat.modeles.find { it.id == o.fiche.getString("id") }
                        when {
                            present?.installe == true -> Text("Installé")
                            present != null && present.id in Etat.arrivees -> Text("En cours")
                            o.conseille -> Button({ installer(o) }, enabled = !prepare) { Text("Installer") }
                            else -> OutlinedButton({ installer(o) }, enabled = !prepare) { Text("Installer") }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun Carte(m: Modele, prendre: () -> Unit, retirer: () -> Unit, ouvrir: () -> Unit) {
    val c = LocalContext.current
    val couleurs = MaterialTheme.colorScheme
    val arrivee = Etat.arrivees[m.id]
    Card(Modifier.fillMaxWidth().padding(16.dp, 6.dp), colors = CardDefaults.cardColors(couleurs.surfaceContainerLow)) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row {
                Text(m.nom, Modifier.weight(1f), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                Text(taille(m.taille), Modifier.padding(start = 12.dp), color = couleurs.onSurfaceVariant)
            }
            Text(m.description, color = couleurs.onSurfaceVariant)
            Verdict(m.verdict, m.conseille)
            if (m.vitesse > 0) Text("Mesuré ici : ${vitesse(m.vitesse)}", style = MaterialTheme.typography.bodyMedium)
            when {
                arrivee != null -> {
                    Jauge(arrivee.fait, couleurs.primary, Modifier.padding(top = 6.dp))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(if (arrivee.verifie) "Vérification du fichier" else "${(arrivee.fait * 100).toInt()} % reçus", Modifier.weight(1f), color = couleurs.onSurfaceVariant)
                        if (!arrivee.verifie) OutlinedButton({ Telechargeur.arreter(c, m.id) }) { Text("Mettre en pause") }
                    }
                }
                m.installe -> Row(verticalAlignment = Alignment.CenterVertically) {
                    FilledTonalButton(ouvrir) { Text(when (m.genre) { "voix" -> "Lire un texte"; "image" -> "Dessiner"; else -> "Discuter" }) }
                    Spacer(Modifier.weight(1f))
                    IconButton(retirer) { Dessin(Icones.Effacer, "Retirer ${m.nom}", 20.dp) }
                }
                else -> Row(verticalAlignment = Alignment.CenterVertically) {
                    if (m.verdict != "trop") Button(prendre) { Text(if (m.recu > 0) "Reprendre à ${m.recu * 100 / m.taille} %" else "Installer") }
                    Spacer(Modifier.weight(1f))
                    if (m.recu > 0 || m.origine != "catalogue") IconButton(retirer) { Dessin(Icones.Effacer, "Retirer ${m.nom}", 20.dp) }
                }
            }
        }
    }
}
