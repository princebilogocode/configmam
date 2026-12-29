package io.github.princebilogocode.configmam

import android.app.AppOpsManager
import android.app.usage.StorageStatsManager
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.graphics.Bitmap
import android.net.Uri
import android.os.Process
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.graphics.drawable.toBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

private data class Logiciel(val paquet: String, val nom: String, val taille: Long)

/** Android ne dit la place prise par les données des autres applications qu'avec cet accord, donné dans ses réglages. */
@Suppress("DEPRECATION")
private fun accord(c: Context) = c.getSystemService(AppOpsManager::class.java).checkOpNoThrow(AppOpsManager.OPSTR_GET_USAGE_STATS, Process.myUid(), c.packageName) == AppOpsManager.MODE_ALLOWED

/** Lire les noms demande d'ouvrir chaque application : la liste se montre au fur et à mesure. */
private suspend fun lister(c: Context, complet: Boolean, montrer: suspend (List<Logiciel>, Boolean) -> Unit) {
    val pm = c.packageManager
    val stats = c.getSystemService(StorageStatsManager::class.java)
    // Les applications du système ne se désinstallent pas : les montrer n'aiderait pas.
    val apps = pm.getInstalledApplications(0).filter { it.flags and ApplicationInfo.FLAG_SYSTEM == 0 && it.packageName != c.packageName }.map { a ->
        val fichiers = (listOf(a.sourceDir) + a.splitSourceDirs.orEmpty()).sumOf { File(it).length() }
        val taille = if (complet) runCatching { stats.queryStatsForPackage(a.storageUuid, a.packageName, Process.myUserHandle()).run { appBytes + dataBytes } }.getOrDefault(fichiers) else fichiers
        a to taille
    }.sortedByDescending { it.second }
    val vus = mutableListOf<Logiciel>()
    apps.forEachIndexed { i, (a, taille) ->
        vus += Logiciel(a.packageName, pm.getApplicationLabel(a).toString(), taille)
        if (i % 12 == 11) montrer(vus.toList(), false)
    }
    montrer(vus, true)
}

@Composable
fun PageLogiciels() {
    val c = LocalContext.current
    var tour by remember { mutableIntStateOf(0) }
    var liste by remember { mutableStateOf<List<Logiciel>?>(null) }
    var entier by remember { mutableStateOf(false) }
    var complet by remember { mutableStateOf(accord(c)) }
    var cherche by rememberSaveable { mutableStateOf("") }
    val retour = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { tour++ }
    LaunchedEffect(tour) {
        complet = accord(c)
        val premier = liste == null
        withContext(Dispatchers.IO) {
            lister(c, complet) { l, fini ->
                // Au retour d'une désinstallation, l'ancienne liste reste affichée jusqu'à la nouvelle.
                if (premier || fini) withContext(Dispatchers.Main) {
                    liste = l
                    entier = fini
                }
            }
        }
    }
    val vus = liste?.filter { it.nom.contains(cherche, true) }
    LazyColumn(Modifier.fillMaxSize()) {
        item {
            Titre("Logiciels")
            liste?.takeIf { entier }?.let { l -> Text("${l.size} installés, ${taille(l.sumOf { it.taille })}${if (complet) "" else " sans leurs données"}", Modifier.padding(horizontal = 20.dp), color = MaterialTheme.colorScheme.onSurfaceVariant) }
            if (!complet) Card(Modifier.fillMaxWidth().padding(16.dp, 12.dp), colors = CardDefaults.cardColors(MaterialTheme.colorScheme.surfaceContainerLow)) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text("Pour compter aussi les données de chaque application, Android demande ton accord : active configmam dans « Accès aux données d'utilisation ».")
                    FilledTonalButton({ retour.launch(Intent(Settings.ACTION_USAGE_ACCESS_SETTINGS)) }) { Text("Ouvrir le réglage") }
                }
            }
            OutlinedTextField(cherche, { cherche = it }, Modifier.fillMaxWidth().padding(16.dp, 8.dp), label = { Text("Chercher") }, singleLine = true)
            if (vus == null) Text("Recherche des logiciels", Modifier.padding(20.dp)) else if (vus.isEmpty()) Text("Aucun logiciel ne porte ce nom.", Modifier.padding(20.dp))
        }
        items(vus.orEmpty(), key = { it.paquet }) { a ->
            Row(Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp, top = 6.dp, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                Vignette(a.paquet)
                Column(Modifier.weight(1f)) {
                    Text(a.nom, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(taille(a.taille), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                // Android montre sa propre demande de confirmation.
                TextButton({ retour.launch(Intent(Intent.ACTION_DELETE, Uri.parse("package:${a.paquet}"))) }) { Text("Désinstaller") }
            }
        }
    }
}

@Composable
private fun Vignette(paquet: String) {
    val c = LocalContext.current
    val image by produceState<ImageBitmap?>(null, paquet) {
        value = withContext(Dispatchers.IO) { runCatching { c.packageManager.getApplicationIcon(paquet).toBitmap(96, 96, Bitmap.Config.ARGB_8888).asImageBitmap() }.getOrNull() }
    }
    Box(Modifier.size(40.dp)) { image?.let { Image(it, null, Modifier.fillMaxSize()) } }
}
