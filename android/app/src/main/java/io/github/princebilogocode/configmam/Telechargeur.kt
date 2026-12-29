package io.github.princebilogocode.configmam

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import kotlin.coroutines.coroutineContext

/** Télécharge les modèles un par un, même quand l'application n'est plus à l'écran, et reprend là où il s'était arrêté. */
class Telechargeur : Service() {
    private val portee = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val tour = Mutex()
    private val travaux = mutableMapOf<String, Job>()

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val id = intent?.getStringExtra("id")
        if (Build.VERSION.SDK_INT >= 29) startForeground(NOTE, note("Préparation", 0f), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC) else startForeground(NOTE, note("Préparation", 0f))
        val m = Etat.modeles.find { it.id == id }
        if (intent?.action == ARRET) travaux[id]?.cancel() else if (m != null && m.id !in travaux) travaux[m.id] = portee.launch { travail(m) }
        fermer()
        return START_NOT_STICKY
    }

    private suspend fun travail(m: Modele) {
        Etat.arrivees[m.id] = Avance(m.recu.toFloat() / m.taille)
        try {
            tour.withLock { launchIO { prendre(m) } }
            Etat.avis = "${m.nom} est installé."
        } catch (e: Refus) {
            Etat.avis = e.message
        } finally {
            Etat.arrivees.remove(m.id)
            travaux.remove(m.id)
            Etat.rafraichir()
            fermer()
        }
    }

    private suspend fun launchIO(bloc: suspend () -> Unit) = kotlinx.coroutines.withContext(Dispatchers.IO) { bloc() }

    private fun fermer() {
        if (travaux.isEmpty()) {
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    private suspend fun prendre(m: Modele) {
        if (m.taille - m.recu + Etat.RESERVE > filesDir.usableSpace) throw Refus("Il n'y a pas assez de place pour ${m.nom}. Libère du stockage puis réessaie.")
        var avant = 0L
        for (p in m.pieces) {
            if (File(p.chemin).length() != p.taille) piece(m, p, avant)
            avant += p.taille
        }
        // Un modèle trouvé sur Hugging Face : le moteur l'ouvre pour de vrai avant qu'on le propose.
        if (m.origine == "hf") Coeur.demande("examiner", "id" to m.id)
    }

    /** `debut` : les octets des fichiers déjà reçus pour ce modèle. */
    private suspend fun piece(m: Modele, p: Piece, debut: Long) {
        val part = File(p.partiel)
        if (part.length() > p.taille) part.delete()
        var essais = 0
        while (part.length() < p.taille) {
            val avant = part.length()
            try {
                suite(m, p, debut)
            } catch (e: IOException) {
                coroutineContext.ensureActive()
                // Le compte repart de zéro dès que des données arrivent.
                essais = if (part.length() > avant) 1 else essais + 1
                if (essais > 6) throw Refus("Le téléchargement de ${m.nom} s'est interrompu. Touche Reprendre quand la connexion revient.")
                delay(2000L * essais)
            }
        }
        if (p.taille > 10_000_000) {
            Etat.arrivees[m.id] = Avance((debut + p.taille).toFloat() / m.taille, verifie = true)
            montrer(note("Vérification de ${m.nom}", 1f))
        }
        if (empreinte(part) != p.sha256) {
            part.delete()
            throw Refus("Le fichier reçu est abîmé, il a été effacé. Relance le téléchargement.")
        }
        if (!part.renameTo(File(p.chemin))) throw Refus("Le modèle n'a pas pu être rangé.")
    }

    private suspend fun suite(m: Modele, p: Piece, debut: Long) {
        val part = File(p.partiel)
        val c = URL(p.adresse).openConnection() as HttpURLConnection
        c.connectTimeout = 20_000
        c.readTimeout = 30_000
        c.setRequestProperty("Range", "bytes=${part.length()}-")
        c.setRequestProperty("Accept-Encoding", "identity")
        try {
            val code = c.responseCode
            if (code != 206 && code != 200) throw IOException("réponse $code")
            // 200 : le serveur renvoie tout depuis le début.
            FileOutputStream(part, code == 206).use { vers ->
                val tampon = ByteArray(1 shl 17)
                var fait = if (code == 206) part.length() else 0L
                var vu = 0L
                c.inputStream.use { de ->
                    while (fait < p.taille) {
                        coroutineContext.ensureActive()
                        val n = de.read(tampon, 0, minOf(tampon.size.toLong(), p.taille - fait).toInt())
                        if (n < 0) throw IOException("connexion coupée")
                        vers.write(tampon, 0, n)
                        fait += n
                        val t = System.nanoTime()
                        if (t - vu > 400_000_000) {
                            vu = t
                            val a = (debut + fait).toFloat() / m.taille
                            Etat.arrivees[m.id] = Avance(a)
                            montrer(note("Téléchargement de ${m.nom}", a))
                        }
                    }
                }
            }
        } finally {
            c.disconnect()
        }
    }

    private suspend fun empreinte(f: File): String {
        val h = MessageDigest.getInstance("SHA-256")
        f.inputStream().use { de ->
            val tampon = ByteArray(1 shl 20)
            while (true) {
                coroutineContext.ensureActive()
                val n = de.read(tampon)
                if (n < 0) break
                h.update(tampon, 0, n)
            }
        }
        return h.digest().joinToString("") { "%02x".format(it) }
    }

    private fun montrer(n: Notification) = getSystemService(NotificationManager::class.java).notify(NOTE, n)

    private fun note(titre: String, fait: Float): Notification {
        getSystemService(NotificationManager::class.java).createNotificationChannel(NotificationChannel(CANAL, "Téléchargements", NotificationManager.IMPORTANCE_LOW))
        val ouvrir = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        return Notification.Builder(this, CANAL)
            .setSmallIcon(R.drawable.notification)
            .setContentTitle(titre)
            .setContentText("${(fait * 100).toInt()} %")
            .setProgress(100, (fait * 100).toInt(), false)
            .setOnlyAlertOnce(true)
            .setOngoing(true)
            .setContentIntent(ouvrir)
            .build()
    }

    /** Android 15 limite la durée quotidienne : le fichier partiel reste, l'utilisateur reprendra. */
    override fun onTimeout(startId: Int, fgsType: Int) {
        travaux.values.toList().forEach { it.cancel() }
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        portee.cancel()
        Etat.arrivees.clear()
        super.onDestroy()
    }

    companion object {
        private const val NOTE = 1
        private const val CANAL = "telechargements"
        private const val ARRET = "arret"

        fun lancer(c: Context, id: String) {
            c.startForegroundService(Intent(c, Telechargeur::class.java).putExtra("id", id))
        }

        fun arreter(c: Context, id: String) {
            c.startForegroundService(Intent(c, Telechargeur::class.java).setAction(ARRET).putExtra("id", id))
        }
    }
}
