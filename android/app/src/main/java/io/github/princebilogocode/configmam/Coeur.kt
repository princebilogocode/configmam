package io.github.princebilogocode.configmam

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject

/** Une demande refusée par le cœur, avec une phrase à montrer telle quelle. */
class Refus(message: String) : Exception(message)

/** Le cœur en Rust : une demande JSON entre, une réponse JSON sort. */
object Coeur {
    init {
        System.loadLibrary("coeur")
    }

    private external fun appel(demande: ByteArray): ByteArray

    /** Peut attendre un disque : jamais depuis le fil de l'écran. */
    fun demande(action: String, vararg avec: Pair<String, Any?>): Any? {
        val d = JSONObject().put("action", action)
        avec.forEach { (k, v) -> d.put(k, v ?: JSONObject.NULL) }
        val r = JSONObject(String(appel(d.toString().toByteArray())))
        if (r.has("erreur")) throw Refus(r.getString("erreur"))
        return r.opt("ok")
    }

    suspend fun demander(action: String, vararg avec: Pair<String, Any?>): Any? = withContext(Dispatchers.IO) { demande(action, *avec) }
}
