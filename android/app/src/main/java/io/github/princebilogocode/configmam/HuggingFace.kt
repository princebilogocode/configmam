package io.github.princebilogocode.configmam

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL

data class Depot(val id: String, val nom: String, val auteur: String, val taille: Long, val verdict: String, val fragile: Boolean, val telechargements: Long, val aimes: Long)
data class Offre(val fiche: JSONObject, val nom: String, val version: String, val description: String, val taille: Long, val verdict: String, val conseille: Boolean)

/** L'explorateur : le cœur choisit les adresses et trie les réponses, ici on va seulement les chercher. */
object HuggingFace {
    val genres = listOf("texte" to "Texte", "libre" to "Sans censure", "voix" to "Voix", "image" to "Images")
    val tris = listOf("tendance" to "Tendance", "telechargements" to "Téléchargements", "aimes" to "J'aime", "recents" to "Plus récents")

    var genre by mutableStateOf("texte")
        private set
    var tri by mutableStateOf("tendance")
        private set
    var mots by mutableStateOf("")
        private set
    var depots by mutableStateOf(emptyList<Depot>())
        private set
    var ecartes by mutableStateOf(0)
        private set
    var suite by mutableStateOf<String?>(null)
        private set
    var charge by mutableStateOf(false)
        private set
    var panne by mutableStateOf<String?>(null)
        private set
    private var vu = false
    private var travail: Job? = null

    /** Le genre tel que le cœur le nomme : « sans censure » est du texte. */
    val sorte get() = if (genre == "libre") "texte" else genre

    fun ouvrir() {
        if (!vu) relancer(0)
    }

    fun choisir(genre: String = this.genre, tri: String = this.tri, mots: String = this.mots) {
        val tape = mots != this.mots
        if (genre == this.genre && tri == this.tri && !tape) return
        this.genre = genre
        this.tri = tri
        this.mots = mots
        relancer(if (tape) 450 else 0)
    }

    /** `attente` : laisser finir de taper avant d'interroger le réseau. */
    fun relancer(attente: Long) {
        travail?.cancel()
        vu = true
        charge = true
        panne = null
        travail = Etat.faire {
            delay(attente)
            depots = emptyList()
            suite = null
            ecartes = 0
            page(Coeur.demander("chercher", "genre" to sorte, "libre" to (genre == "libre"), "texte" to mots, "tri" to tri) as String)
        }
    }

    fun continuer() {
        val u = suite ?: return
        if (charge) return
        charge = true
        travail = Etat.faire { page(u) }
    }

    private suspend fun page(adresse: String) {
        try {
            val (corps, lien) = lire(adresse)
            val r = Coeur.demander("trier", "genre" to sorte, "page" to corps, "lien" to lien) as JSONObject
            val neufs = r.getJSONArray("depots").objets().map {
                Depot(it.getString("depot"), it.getString("nom"), it.getString("auteur"), it.getLong("taille"), it.getString("verdict"), it.getBoolean("fragile"), it.getLong("telechargements"), it.getLong("aimes"))
            }
            depots = (depots + neufs).distinctBy { it.id }
            ecartes += r.getInt("ecartes")
            suite = if (r.isNull("suite")) null else r.getString("suite")
            charge = false
        } catch (e: IOException) {
            panne = "Hugging Face ne répond pas. Vérifie ta connexion."
            vu = false
            charge = false
        } catch (e: Refus) {
            panne = e.message
            charge = false
        }
    }

    suspend fun offres(d: Depot): List<Offre> = try {
        val r = Coeur.demander("offres", "genre" to sorte, "page" to lire(Coeur.demander("depot", "depot" to d.id) as String).first) as JSONObject
        (r.get("offres") as JSONArray).objets().map {
            val f = it.getJSONObject("fiche")
            Offre(f, f.getString("nom"), it.getString("version"), it.getString("description"), it.getLong("taille"), it.getString("verdict"), it.getBoolean("conseille"))
        }
    } catch (e: IOException) {
        throw Refus("Hugging Face ne répond pas. Vérifie ta connexion.")
    }

    /** Ajoute le modèle à la liste et lance son téléchargement. Une image est d'abord reconnue sur son premier mégaoctet. */
    suspend fun installer(c: Context, o: Offre) {
        if (o.fiche.getString("genre") == "image") {
            val f = o.fiche.getJSONArray("fichiers").getJSONObject(0)
            val tete = Coeur.demander("entete", "nom" to f.getString("nom")) as String
            try {
                withContext(Dispatchers.IO) { debut(f.getString("adresse"), File(tete)) }
            } catch (e: IOException) {
                throw Refus("Hugging Face ne répond pas. Vérifie ta connexion.")
            }
            Coeur.demander("reconnaitre", "nom" to f.getString("nom"), "taille" to f.getLong("taille"))
        }
        val id = (Coeur.demander("ajouter", "fiche" to o.fiche) as JSONObject).getString("id")
        Etat.lireModeles()
        Telechargeur.lancer(c, id)
    }

    private suspend fun lire(adresse: String): Pair<String, String> = withContext(Dispatchers.IO) {
        val c = ouvrir(adresse)
        try {
            if (c.responseCode != 200) throw IOException("réponse ${c.responseCode}")
            c.inputStream.use { String(it.readBytes()) } to (c.getHeaderField("Link") ?: "")
        } finally {
            c.disconnect()
        }
    }

    private fun debut(adresse: String, vers: File) {
        val c = ouvrir(adresse)
        c.setRequestProperty("Range", "bytes=0-1048575")
        try {
            if (c.responseCode != 206) throw IOException("réponse ${c.responseCode}")
            c.inputStream.use { de -> vers.outputStream().use { de.copyTo(it) } }
        } finally {
            c.disconnect()
        }
    }

    private fun ouvrir(adresse: String) = (URL(adresse).openConnection() as HttpURLConnection).apply {
        connectTimeout = 15_000
        readTimeout = 30_000
        setRequestProperty("User-Agent", "configmam")
    }
}
