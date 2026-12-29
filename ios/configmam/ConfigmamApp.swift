import SwiftUI

final class Delegue: NSObject, UIApplicationDelegate {
    func application(_ a: UIApplication, handleEventsForBackgroundURLSession id: String, completionHandler: @escaping () -> Void) {
        Telechargeur.commun.reveil = completionHandler
        Telechargeur.commun.reprendreSuivi()
    }

    /// Le système manque de mémoire : le modèle rend la sienne, sauf en pleine réponse.
    func applicationDidReceiveMemoryWarning(_ a: UIApplication) {
        Etat.commun.liberer()
    }
}

@main
struct ConfigmamApp: App {
    @UIApplicationDelegateAdaptor private var delegue: Delegue

    var body: some Scene {
        WindowGroup { Fenetre().onAppear { Etat.commun.demarrer() } }
    }
}

struct Fenetre: View {
    enum Page: String { case cstudio, modeles, appareil }
    // « -page modeles -mode voix » au lancement ouvre directement une page.
    @State private var page = Page(rawValue: UserDefaults.standard.string(forKey: "page") ?? "") ?? .cstudio
    @State private var mode = UserDefaults.standard.string(forKey: "mode") ?? "texte"
    @State private var etat = Etat.commun

    var body: some View {
        TabView(selection: $page) {
            PageCStudio(mode: $mode) {
                // Arriver sur le bon genre de modèle quand il en manque un.
                if HuggingFace.commun.sorte != mode { HuggingFace.commun.genre = mode }
                page = .modeles
            }
                .tabItem { Label("CStudio", systemImage: "bubble.left") }.tag(Page.cstudio)
            PageModeles {
                mode = $0
                page = .cstudio
            }
                .tabItem { Label("Modèles", systemImage: "shippingbox") }.tag(Page.modeles)
            PageAppareil()
                .tabItem { Label("Appareil", systemImage: "iphone") }.tag(Page.appareil)
        }
        .alert(etat.avis ?? "", isPresented: Binding(get: { etat.avis != nil }, set: { if !$0 { etat.avis = nil } })) { Button("OK") {} }
    }
}
