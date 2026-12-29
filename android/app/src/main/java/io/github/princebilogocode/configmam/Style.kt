package io.github.princebilogocode.configmam

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import java.text.NumberFormat
import java.util.Locale

private val Sombre = darkColorScheme(
    primary = Color(0xFF35D0B8), onPrimary = Color(0xFF06201C), primaryContainer = Color(0xFF17443E), onPrimaryContainer = Color(0xFFE9F0EF),
    secondary = Color(0xFF35D0B8), onSecondary = Color(0xFF06201C), secondaryContainer = Color(0xFF17443E), onSecondaryContainer = Color(0xFFE9F0EF),
    background = Color(0xFF101718), onBackground = Color(0xFFE9F0EF), surface = Color(0xFF101718), onSurface = Color(0xFFE9F0EF),
    onSurfaceVariant = Color(0xFF9AABAA), surfaceVariant = Color(0xFF263233), outline = Color(0xFF6F8280), outlineVariant = Color(0xFF263233),
    surfaceContainerLowest = Color(0xFF0B1112), surfaceContainerLow = Color(0xFF182122), surfaceContainer = Color(0xFF0B1112),
    surfaceContainerHigh = Color(0xFF182122), surfaceContainerHighest = Color(0xFF263233), error = Color(0xFFF27D72), onError = Color(0xFF2B0905),
)
private val Clair = lightColorScheme(
    primary = Color(0xFF0A7F6F), onPrimary = Color.White, primaryContainer = Color(0xFFCDEBE5), onPrimaryContainer = Color(0xFF14201F),
    secondary = Color(0xFF0A7F6F), onSecondary = Color.White, secondaryContainer = Color(0xFFCDEBE5), onSecondaryContainer = Color(0xFF14201F),
    background = Color(0xFFF3F6F5), onBackground = Color(0xFF14201F), surface = Color(0xFFF3F6F5), onSurface = Color(0xFF14201F),
    onSurfaceVariant = Color(0xFF566664), surfaceVariant = Color(0xFFE3EAE8), outline = Color(0xFF7C8E8B), outlineVariant = Color(0xFFDCE4E2),
    surfaceContainerLowest = Color.White, surfaceContainerLow = Color.White, surfaceContainer = Color(0xFFE8EEEC),
    surfaceContainerHigh = Color.White, surfaceContainerHighest = Color(0xFFE3EAE8), error = Color(0xFFBE3A2E), onError = Color.White,
)

/** Les couleurs d'état ne servent qu'aux états, toujours avec un mot à côté. */
val ColorScheme.bien get() = if (this === Sombre) Color(0xFF4FD18B) else Color(0xFF14794A)
val ColorScheme.juste get() = if (this === Sombre) Color(0xFFEBC04F) else Color(0xFF8A6400)

@Composable
fun Theme(contenu: @Composable () -> Unit) = MaterialTheme(colorScheme = if (isSystemInDarkTheme()) Sombre else Clair, content = contenu)

/** Des icônes au trait, dessinées ici : pas de bibliothèque pour dix dessins. */
object Icones {
    private fun trait(nom: String, d: String) = ImageVector.Builder(nom, 24.dp, 24.dp, 24f, 24f).apply {
        addPath(PathParser().parsePathString(d).toNodes(), stroke = SolidColor(Color.Black), strokeLineWidth = 1.8f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round)
    }.build()

    val Discussion = trait("discussion", "M5 5h14a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-7l-5 4v-4H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z")
    val Modeles = trait("modeles", "M12 3l8 4.5v9L12 21l-8-4.5v-9zM4 7.5l8 4.5 8-4.5M12 12v9")
    val Appareil = trait("appareil", "M8 2.5h8a2 2 0 0 1 2 2v15a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2v-15a2 2 0 0 1 2-2zM11 18.5h2")
    val Logiciels = trait("logiciels", "M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h6v6h-6z")
    val Liste = trait("liste", "M4 7h16M4 12h16M4 17h10")
    val Plus = trait("plus", "M12 5v14M5 12h14")
    val Envoyer = trait("envoyer", "M12 19V5M6 11l6-6 6 6")
    val Arreter = trait("arreter", "M7 7h10v10H7z")
    val Reglages = trait("reglages", "M4 8h9M17 8h3M4 16h3M11 16h9M15 6v4M9 14v4")
    val Effacer = trait("effacer", "M4 7h16M9 7V4h6v3M6.5 7l1 13h9l1-13M10 11v5M14 11v5")
    val Bas = trait("bas", "M6 9l6 6 6-6")
    val Chercher = trait("chercher", "M10.5 4a6.5 6.5 0 1 1 0 13a6.5 6.5 0 1 1 0-13zM15.5 15.5L20 20")
    val Fermer = trait("fermer", "M6 6l12 12M18 6L6 18")
    val Lire = trait("lire", "M8 5l11 7-11 7z")
    val Pause = trait("pause", "M9 5v14M15 5v14")
    val Partager = trait("partager", "M12 15V4M8 8l4-4 4 4M5 12v7a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-7")
    val Garder = trait("garder", "M12 4v11M8 11l4 4 4-4M5 20h14")
    val Copier = trait("copier", "M9 9h10v11H9zM5 15V4h10")
}

private fun nombre(x: Double, chiffres: Int) = NumberFormat.getNumberInstance(Locale.FRANCE).apply { maximumFractionDigits = chiffres }.format(x)

/** Fichiers et stockage, comptés comme Android les affiche. */
fun taille(n: Long) = if (n >= 1_000_000_000) "${nombre(n / 1e9, if (n >= 100_000_000_000) 0 else 1)} Go" else "${nombre(n / 1e6, 0)} Mo"
fun memoire(n: Long) = "${nombre(n / 1073741824.0, 1)} Go"
fun vitesse(v: Double) = "${nombre(v, 1)} tokens/s"

/** « 1,3 M », « 45 k » : un ordre de grandeur suffit pour une popularité. */
fun compte(n: Long) = when {
    n >= 1_000_000 -> "${nombre(n / 1e6, 1)} M"
    n >= 1_000 -> "${nombre(n / 1e3, 0)} k"
    else -> "$n"
}
fun duree(s: Double) = if (s < 60) "${nombre(s, 0)} s" else "${(s / 60).toInt()} min ${"%02d".format((s % 60).toInt())} s"

@Composable
fun Titre(texte: String, modifier: Modifier = Modifier) =
    Text(texte, modifier.padding(horizontal = 20.dp, vertical = 14.dp), style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)

@Composable
fun Jauge(part: Float, couleur: Color, modifier: Modifier = Modifier, hauteur: Dp = 10.dp) {
    val forme = RoundedCornerShape(hauteur / 2)
    Box(modifier.fillMaxWidth().height(hauteur).clip(forme).background(MaterialTheme.colorScheme.surfaceVariant).clearAndSetSemantics {}) {
        Box(Modifier.fillMaxHeight().fillMaxWidth(part.coerceIn(0f, 1f)).clip(forme).background(couleur))
    }
}

@Composable
fun Ligne(nom: String, valeur: String) = Row(Modifier.fillMaxWidth().padding(vertical = 7.dp)) {
    Text(nom, Modifier.weight(1f), color = MaterialTheme.colorScheme.onSurfaceVariant)
    Spacer(Modifier.size(12.dp))
    Text(valeur, fontWeight = FontWeight.Medium)
}

@Composable
fun Dessin(image: ImageVector, description: String?, taille: Dp = 24.dp) = Icon(image, description, Modifier.size(taille))
