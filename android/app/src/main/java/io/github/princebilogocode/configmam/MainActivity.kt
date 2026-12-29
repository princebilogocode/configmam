package io.github.princebilogocode.configmam

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent { Theme { Fenetre() } }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Fenetre() {
    var page by rememberSaveable { mutableIntStateOf(0) }
    var mode by rememberSaveable { mutableStateOf("texte") }
    val bulles = remember { SnackbarHostState() }
    LaunchedEffect(Etat.avis) {
        Etat.avis?.let {
            bulles.showSnackbar(it)
            Etat.avis = null
        }
    }
    // Le bouton retour ramène à la discussion avant de quitter.
    BackHandler(page != 0) { page = 0 }
    val pages = listOf("CStudio" to Icones.Discussion, "Modèles" to Icones.Modeles, "Appareil" to Icones.Appareil, "Logiciels" to Icones.Logiciels)
    Scaffold(
        snackbarHost = { SnackbarHost(bulles) },
        bottomBar = {
            if (!WindowInsets.isImeVisible) NavigationBar {
                pages.forEachIndexed { i, (nom, image) ->
                    NavigationBarItem(page == i, { page = i }, { Dessin(image, null) }, label = { Text(nom) })
                }
            }
        },
    ) { marge ->
        Box(Modifier.fillMaxSize().padding(marge).consumeWindowInsets(marge).imePadding()) {
            if (Etat.pret) when (page) {
                0 -> PageCStudio(mode, { mode = it }) {
                    // Arriver sur le bon genre de modèle quand il en manque un.
                    if (HuggingFace.sorte != mode) HuggingFace.choisir(genre = mode)
                    page = 1
                }
                1 -> PageModeles {
                    mode = it
                    page = 0
                }
                2 -> PageAppareil()
                else -> PageLogiciels()
            }
        }
    }
}
