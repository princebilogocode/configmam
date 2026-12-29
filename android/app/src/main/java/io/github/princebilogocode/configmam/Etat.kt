package io.github.princebilogocode.configmam

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

data class Piece(val chemin: String, val partiel: String, val adresse: String, val taille: Long, val sha256: String)

/** `genre` : texte, voix ou image. `origine` : catalogue, hf ou fichier. */
data class Modele(
    val id: String, val nom: String, val description: String, val genre: String, val libre: Boolean, val origine: String, val taille: Long, val pieces: List<Piece>,
    val verdict: String, val installe: Boolean, val conseille: Boolean, val recu: Long, val vitesse: Double,
)

data class Message(val deMoi: Boolean, val texte: String, val reflexion: String, val vitesse: Double)
data class Discussion(val id: Long, val messages: List<Message>)
data class Entree(val id: Long, val titre: String, val quand: Long)
data class Direct(val phase: String, val lu: Double, val texte: String, val reflexion: String, val vitesse: Double)
data class Reglages(val modele: String = "", val modeleVoix: String = "", val modeleImage: String = "", val voix: String = "", val consignes: String = "", val temperature: Double = 0.7, val reflechir: Boolean = false, val longueur: Int = 1024)

/** `fait` va de 0 à 1 ; `verifie` quand le fichier est complet et que son empreinte se calcule. */
data class Avance(val fait: Float, val verifie: Boolean = false)

/** Une voix ou une image en cours de création. */
data class Travail(val genre: String, val phase: String, val fait: Float, val vue: Int, val apercu: String)
data class Creation(val fichier: String, val chemin: String, val genre: String, val texte: String, val traduit: String, val detail: String, val quand: Long, val duree: Double, val calcul: Double)

fun JSONArray.objets() = List(length()) { getJSONObject(it) }

/** Ce que les écrans montrent. Il vit avec l'application, pas avec une fenêtre : tourner le téléphone ne perd rien. */
object Etat {
    private val portee = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var app: Context

    var pret by mutableStateOf(false)
        private set
    var modeles by mutableStateOf(emptyList<Modele>())
        private set
    var reglages by mutableStateOf(Reglages())
        private set
    var discussions by mutableStateOf(emptyList<Entree>())
        private set
    var ouverte by mutableStateOf<Discussion?>(null)
        private set
    var direct by mutableStateOf<Direct?>(null)
        private set
    var travail by mutableStateOf<Travail?>(null)
        private set
    var creations by mutableStateOf(emptyList<Creation>())
        private set
    var voix by mutableStateOf(emptyList<Pair<String, String>>())
        private set
    var humeurs by mutableStateOf(emptyList<String>())
        private set

    /** Un seul calcul à la fois : la mémoire d'un téléphone n'en permet pas deux. */
    val occupe get() = direct != null || travail != null

    /** Une phrase à montrer en bas de l'écran. */
    var avis by mutableStateOf<String?>(null)

    /** Les téléchargements en cours, par modèle. */
    val arrivees = mutableStateMapOf<String, Avance>()
    var copie by mutableStateOf<Avance?>(null)
        private set

    fun installes(genre: String) = modeles.filter { it.installe && it.genre == genre }

    /** Le modèle réglé pour ce genre, sinon le premier installé : la même règle que le cœur. */
    fun choisi(genre: String): Modele? {
        val id = when (genre) {
            "voix" -> reglages.modeleVoix
            "image" -> reglages.modeleImage
            else -> reglages.modele
        }
        return installes(genre).let { l -> l.find { it.id == id } ?: l.firstOrNull() }
    }

    fun faire(bloc: suspend () -> Unit) = portee.launch {
        try {
            bloc()
        } catch (e: Refus) {
            avis = e.message
        }
    }

    fun demarrer(c: Context) {
        app = c.applicationContext
        faire {
            Coeur.demander("demarrer", "dossier" to app.filesDir.absolutePath)
            lireReglages()
            lireModeles()
            lireDiscussions()
            lireCreations()
            val v = Coeur.demander("voix") as JSONObject
            voix = v.getJSONArray("voix").objets().map { it.getString("nom") to it.getString("description") }
            humeurs = v.getJSONArray("humeurs").let { h -> List(h.length()) { h.getString(it) } }
            pret = true
        }
    }

    suspend fun lireModeles() {
        val liste = (Coeur.demander("modeles") as JSONArray).objets()
        modeles = liste.map {
            Modele(
                it.getString("id"), it.getString("nom"), it.getString("description"), it.getString("genre"), it.getBoolean("libre"), it.getString("origine"), it.getLong("taille"),
                it.getJSONArray("fichiers").objets().map { f -> Piece(f.getString("chemin"), f.getString("partiel"), f.getString("adresse"), f.getLong("taille"), f.getString("sha256")) },
                it.getString("verdict"), it.getBoolean("installe"), it.optBoolean("conseille"), it.optLong("recu"), it.optDouble("vitesse", 0.0),
            )
        }
    }

    private suspend fun lireReglages() {
        val r = Coeur.demander("reglages") as JSONObject
        reglages = Reglages(r.getString("modele"), r.getString("modele_voix"), r.getString("modele_image"), r.getString("voix"), r.getString("consignes"), r.getDouble("temperature"), r.getBoolean("reflechir"), r.getInt("longueur"))
    }

    private suspend fun ecrireReglage(nom: String, valeur: Any) {
        Coeur.demander("regler", "valeurs" to JSONObject().put(nom, valeur))
        lireReglages()
    }

    private suspend fun lireDiscussions() {
        discussions = (Coeur.demander("discussions") as JSONArray).objets().map { Entree(it.getLong("id"), it.getString("title"), it.getLong("at")) }
    }

    private suspend fun lireDiscussion(id: Long) {
        val d = Coeur.demander("discussion", "id" to id) as JSONObject
        ouverte = Discussion(id, d.getJSONArray("msgs").objets().map { Message(it.getBoolean("user"), it.getString("text"), it.getString("think"), it.getDouble("speed")) })
    }

    private suspend fun lireCreations() {
        creations = (Coeur.demander("creations") as JSONArray).objets().map {
            Creation(
                it.getString("fichier"), it.getString("chemin"), it.getString("genre"), it.getString("texte"), it.getString("traduit"), it.getString("detail"),
                it.getLong("quand"), it.getDouble("duree"), it.getDouble("calcul"),
            )
        }
    }

    fun utiliser(m: Modele) = regler(when (m.genre) { "voix" -> "modele_voix"; "image" -> "modele_image"; else -> "modele" }, m.id)

    fun dire(texte: String, humeur: String, vitesse: Float, fini: (Creation) -> Unit) =
        creer("voix", arrayOf("texte" to texte, "voix" to reglages.voix, "humeur" to humeur, "vitesse" to vitesse.toDouble()), fini)

    fun peindre(texte: String, largeur: Int, hauteur: Int, fini: (Creation) -> Unit) =
        creer("image", arrayOf("texte" to texte, "largeur" to largeur, "hauteur" to hauteur), fini)

    private fun creer(genre: String, avec: Array<Pair<String, Any?>>, fini: (Creation) -> Unit) {
        if (occupe) return
        travail = Travail(genre, "chargement", 0f, 0, "")
        faire {
            try {
                Coeur.demander(if (genre == "voix") "dire" else "peindre", *avec)
                while (true) {
                    val t = Coeur.demander("suivre") as JSONObject
                    if (t.getString("phase") == "fini") {
                        if (t.getString("erreur").isNotEmpty()) throw Refus(t.getString("erreur"))
                        lireCreations()
                        creations.find { it.fichier == t.getString("fichier") }?.let(fini)
                        break
                    }
                    travail = Travail(genre, t.getString("phase"), t.getDouble("fait").toFloat(), t.getInt("vue"), t.getString("apercu"))
                    delay(150)
                }
            } finally {
                travail = null
            }
        }
    }

    fun jeter(c: Creation) = faire {
        Coeur.demander("jeter", "fichier" to c.fichier)
        lireCreations()
    }

    fun rafraichir() = faire { lireModeles() }
    fun regler(nom: String, valeur: Any) = faire { ecrireReglage(nom, valeur) }
    fun liberer() = faire { Coeur.demander("liberer") }
    fun arreter() = faire { Coeur.demander("arreter") }

    fun nouvelle() {
        if (direct == null) ouverte = null
    }

    fun ouvrir(id: Long) = faire { if (direct == null) lireDiscussion(id) }

    fun effacer(id: Long) = faire {
        Coeur.demander("effacer", "id" to id)
        if (ouverte?.id == id) ouverte = null
        lireDiscussions()
    }

    fun demander(texte: String) {
        if (occupe) return
        // Tout de suite, avant même que le cœur réponde : le message doit apparaître sous le doigt.
        val avant = ouverte
        ouverte = Discussion(avant?.id ?: 0, avant?.messages.orEmpty() + Message(true, texte.trim(), "", 0.0))
        direct = Direct("chargement", 0.0, "", "", 0.0)
        faire {
            try {
                val id = (Coeur.demander("demander", "id" to avant?.id, "texte" to texte) as JSONObject).getLong("id")
                var erreur = ""
                while (true) {
                    val l = Coeur.demander("lire") as JSONObject
                    if (l.getString("phase") == "fini") {
                        erreur = l.getString("erreur")
                        break
                    }
                    direct = Direct(l.getString("phase"), l.getDouble("lu"), l.getString("texte"), l.getString("reflexion"), l.getDouble("vitesse"))
                    delay(90)
                }
                lireDiscussion(id)
                lireDiscussions()
                lireModeles()
                if (erreur.isNotEmpty()) avis = erreur
            } catch (e: Refus) {
                ouverte = avant
                throw e
            } finally {
                direct = null
            }
        }
    }

    fun retirer(id: String) = faire {
        Coeur.demander("retirer", "id" to id)
        lireModeles()
    }

    /** Un fichier GGUF choisi par l'utilisateur : copié, puis examiné par le moteur avant d'apparaître. */
    fun importer(source: Uri) {
        if (copie != null) return
        copie = Avance(0f)
        faire {
            try {
                val id = withContext(Dispatchers.IO) { copier(source) }
                val genre = (Coeur.demander("examiner", "id" to id) as JSONObject).getString("genre")
                lireModeles()
                ecrireReglage(if (genre == "image") "modele_image" else "modele", id)
                avis = "Modèle ajouté."
            } finally {
                copie = null
            }
        }
    }

    private fun copier(source: Uri): String {
        var nom = "modele"
        var taille = 0L
        app.contentResolver.query(source, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use {
            if (it.moveToFirst()) {
                nom = it.getString(0) ?: nom
                taille = if (it.isNull(1)) 0 else it.getLong(1)
            }
        }
        if (!nom.endsWith(".gguf", ignoreCase = true)) throw Refus("Choisis un fichier de modèle, au format GGUF.")
        if (taille + RESERVE > app.filesDir.usableSpace) throw Refus("Il n'y a pas assez de place pour copier ce modèle.")
        val base = nom.dropLast(5).map { if (it.isLetterOrDigit() || it in "-_.") it else '-' }.joinToString("").trimStart('.').take(80).ifEmpty { "modele" }
        fun but(id: String) = File(Coeur.demande("chemin", "id" to id) as String)
        val id = generateSequence(0) { it + 1 }.map { if (it == 0) base else "$base-$it" }.first { i -> !but(i).exists() && modeles.none { it.id == i } }
        val part = File(but(id).path.removeSuffix(".gguf") + ".part")
        try {
            app.contentResolver.openInputStream(source).use { de ->
                de ?: throw Refus("Ce fichier ne peut pas être lu.")
                part.outputStream().use { vers ->
                    val tampon = ByteArray(1 shl 20)
                    var fait = 0L
                    while (true) {
                        val n = de.read(tampon)
                        if (n < 0) break
                        vers.write(tampon, 0, n)
                        fait += n
                        if (taille > 0) copie = Avance(fait.toFloat() / taille)
                    }
                }
            }
            if (!part.renameTo(but(id))) throw Refus("La copie n'a pas pu être terminée.")
        } catch (e: java.io.IOException) {
            throw Refus("La copie s'est arrêtée : ${e.message}")
        } finally {
            part.delete()
        }
        return id
    }

    /** Laissé libre sur le téléphone : un stockage plein empêche Android de fonctionner correctement. */
    const val RESERVE = 1_000_000_000L
}
