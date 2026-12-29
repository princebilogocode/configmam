package io.github.princebilogocode.configmam

import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.os.Build
import android.os.Environment
import android.os.StatFs
import android.os.SystemClock
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay

private class Mesures(c: Context) {
    val memoire = ActivityManager.MemoryInfo().also { c.getSystemService(ActivityManager::class.java).getMemoryInfo(it) }
    private val disque = StatFs(Environment.getDataDirectory().path)
    val stockage = disque.totalBytes
    val libre = disque.availableBytes
    private val b: Intent? = c.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
    val charge = b?.let { it.getIntExtra(BatteryManager.EXTRA_LEVEL, 0).toFloat() / it.getIntExtra(BatteryManager.EXTRA_SCALE, 100) } ?: 0f
    val degres = (b?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 0) ?: 0) / 10.0
    val branchee = (b?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0) != 0
    val sante = when (b?.getIntExtra(BatteryManager.EXTRA_HEALTH, 0)) {
        BatteryManager.BATTERY_HEALTH_GOOD -> "Bonne"
        BatteryManager.BATTERY_HEALTH_OVERHEAT -> "Trop chaude"
        BatteryManager.BATTERY_HEALTH_DEAD -> "Usée"
        BatteryManager.BATTERY_HEALTH_COLD -> "Trop froide"
        else -> "Inconnue"
    }
    val allume = SystemClock.elapsedRealtime() / 60_000
}

@Composable
fun PageAppareil() {
    val c = LocalContext.current
    val m by produceState(Mesures(c)) {
        while (true) {
            delay(2000)
            value = Mesures(c)
        }
    }
    val couleurs = MaterialTheme.colorScheme
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(bottom = 20.dp)) {
        val marque = Build.MANUFACTURER.replaceFirstChar { it.uppercase() }
        Titre(if (Build.MODEL.startsWith(Build.MANUFACTURER, true)) Build.MODEL else "$marque ${Build.MODEL}")
        val pris = m.memoire.totalMem - m.memoire.availMem
        Bloc("Mémoire", "${memoire(m.memoire.availMem)} disponibles sur ${memoire(m.memoire.totalMem)}", pris.toFloat() / m.memoire.totalMem, if (m.memoire.lowMemory) couleurs.error else couleurs.primary) {
            Text("Android remplit volontairement la mémoire avec les applications récentes, et la reprend dès qu'il en a besoin.", style = MaterialTheme.typography.bodySmall, color = couleurs.onSurfaceVariant)
        }
        val plein = 1f - m.libre.toFloat() / m.stockage
        Bloc("Stockage", "${taille(m.libre)} libres sur ${taille(m.stockage)}", plein, if (plein > .95f) couleurs.error else if (plein > .88f) couleurs.juste else couleurs.primary) {
            if (plein > .88f) Text("Le stockage est presque plein. La page Logiciels montre ce qui prend de la place.", style = MaterialTheme.typography.bodySmall, color = couleurs.onSurfaceVariant)
        }
        Bloc("Batterie", "${(m.charge * 100).toInt()} %${if (m.branchee) ", en charge" else ""}", m.charge, if (m.charge < .15f && !m.branchee) couleurs.error else couleurs.primary) {
            Ligne("Température", "%.1f °C".format(m.degres))
            Ligne("État", m.sante)
        }
        Bloc("Système", null, null, couleurs.primary) {
            if (Build.VERSION.SDK_INT >= 31 && Build.SOC_MODEL != Build.UNKNOWN) Ligne("Puce", "${Build.SOC_MANUFACTURER} ${Build.SOC_MODEL}")
            Ligne("Cœurs", "${Runtime.getRuntime().availableProcessors()}")
            Ligne("Android", Build.VERSION.RELEASE)
            Ligne("Correctif de sécurité", Build.VERSION.SECURITY_PATCH)
            Ligne("Allumé depuis", if (m.allume >= 1440) "${m.allume / 1440} j ${m.allume % 1440 / 60} h" else "${m.allume / 60} h ${m.allume % 60} min")
        }
    }
}

@Composable
private fun Bloc(nom: String, resume: String?, part: Float?, couleur: Color, suite: @Composable () -> Unit) {
    Card(Modifier.fillMaxWidth().padding(16.dp, 6.dp), colors = CardDefaults.cardColors(MaterialTheme.colorScheme.surfaceContainerLow)) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(nom, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            if (resume != null) Text(resume)
            if (part != null) Jauge(part, couleur)
            Column { suite() }
        }
    }
}
