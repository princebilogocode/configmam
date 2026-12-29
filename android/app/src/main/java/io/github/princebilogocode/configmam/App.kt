package io.github.princebilogocode.configmam

import android.app.Application

class App : Application() {
    override fun onCreate() {
        super.onCreate()
        Etat.demarrer(this)
    }

    /** Le système manque de place et l'application n'est plus à l'écran : le modèle rend sa mémoire. */
    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level >= TRIM_MEMORY_BACKGROUND) Etat.liberer()
    }
}
