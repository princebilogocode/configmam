package io.github.princebilogocode.configmam

import android.content.ClipData
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.media.MediaPlayer
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File
import java.io.IOException

/** Un seul son à la fois. */
object Lecteur {
    private var lecteur: MediaPlayer? = null
    var fichier by mutableStateOf<String?>(null)
        private set
    var joue by mutableStateOf(false)
        private set

    fun basculer(c: Creation) {
        val l = lecteur
        if (l != null && fichier == c.fichier) {
            if (joue) l.pause() else l.start()
            joue = !joue
            return
        }
        arreter()
        try {
            lecteur = MediaPlayer().apply {
                setDataSource(c.chemin)
                setOnCompletionListener { this@Lecteur.arreter() }
                prepare()
                start()
            }
            fichier = c.fichier
            joue = true
        } catch (e: IOException) {
            arreter()
            Etat.avis = "Ce son ne peut pas être lu."
        }
    }

    fun arreter() {
        lecteur?.release()
        lecteur = null
        fichier = null
        joue = false
    }
}

private val Creation.type get() = if (genre == "image") "image/png" else "audio/wav"

fun partager(c: Context, x: Creation) {
    val u = FileProvider.getUriForFile(c, "${c.packageName}.partages", File(x.chemin))
    val i = Intent(Intent.ACTION_SEND).setType(x.type).putExtra(Intent.EXTRA_STREAM, u).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    i.clipData = ClipData.newRawUri(null, u)
    c.startActivity(Intent.createChooser(i, null))
}

/** Copie dans la galerie ou la musique du téléphone. Avant Android 10, il faut passer par le partage. */
val copiePossible = Build.VERSION.SDK_INT >= 29

fun garder(c: Context, x: Creation) = Etat.faire {
    if (Build.VERSION.SDK_INT < 29) return@faire
    val image = x.genre == "image"
    withContext(Dispatchers.IO) {
        val v = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, "configmam-${x.fichier}")
            put(MediaStore.MediaColumns.MIME_TYPE, x.type)
            put(MediaStore.MediaColumns.RELATIVE_PATH, (if (image) Environment.DIRECTORY_PICTURES else Environment.DIRECTORY_MUSIC) + "/configmam")
        }
        try {
            val u = c.contentResolver.insert(if (image) MediaStore.Images.Media.EXTERNAL_CONTENT_URI else MediaStore.Audio.Media.EXTERNAL_CONTENT_URI, v) ?: throw IOException()
            c.contentResolver.openOutputStream(u).use { vers -> File(x.chemin).inputStream().use { it.copyTo(vers ?: throw IOException()) } }
        } catch (e: IOException) {
            throw Refus("L'enregistrement n'a pas abouti. Vérifie la place libre.")
        }
    }
    Etat.avis = if (image) "Image enregistrée dans la galerie." else "Son enregistré dans Musique."
}

/** Où en est la voix ou l'image demandée, avec de quoi l'arrêter. */
@Composable
fun Avancement(t: Travail) = Column(Modifier.fillMaxWidth()) {
    Jauge(t.fait, MaterialTheme.colorScheme.primary)
    Row(Modifier.padding(top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        val pourcent = "${(t.fait * 100).toInt()} %"
        val mot = when (t.phase) {
            "traduction" -> "Traduction de la description en anglais"
            "chargement" -> "Chargement du modèle"
            "finition" -> "Finition, $pourcent"
            else -> if (t.genre == "image") "Dessin, $pourcent" else "Création du son, $pourcent"
        }
        Text(mot, Modifier.weight(1f), color = MaterialTheme.colorScheme.onSurfaceVariant)
        OutlinedButton({ Etat.arreter() }) { Text("Arrêter") }
    }
}
