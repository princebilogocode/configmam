import Network
import SwiftUI
import UniformTypeIdentifiers

/// `ouvrir` mène à la page qui se sert de ce genre de modèle.
struct PageModeles: View {
    let ouvrir: (String) -> Void
    @State private var etat = Etat.commun
    @State private var hf = HuggingFace.commun
    @State private var t = Telechargeur.commun
    @State private var aRetirer: Modele?
    @State private var aPayer: Achat?
    @State private var regarde: Depot?
    @State private var fichier = false
    @State private var reseau = Reseau()

    init(ouvrir: @escaping (String) -> Void) { self.ouvrir = ouvrir }

    private var ici: [Modele] {
        let mots = hf.mots.split(separator: " ")
        return etat.modeles.filter { m in
            m.genre == hf.sorte && (hf.sorte != "texte" || m.libre == (hf.genre == "libre")) && mots.allSatisfy { m.nom.localizedCaseInsensitiveContains($0) }
        }
    }
    private func amoi(_ m: Modele) -> Bool { m.installe || m.origine != "catalogue" || t.arrivees[m.id] != nil || t.pauses[m.id] != nil }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    Picker("Genre", selection: $hf.genre) { ForEach(HuggingFace.genres, id: \.0) { Text($0.1).tag($0.0) } }.pickerStyle(.segmented)
                } footer: {
                    Text("\(taille(Etat.libre)) libres sur cet iPhone")
                }
                .listRowBackground(Color.clear).listRowInsets(.init())
                cartes("Sur ton iPhone", ici.filter(amoi))
                cartes("Conseillés pour ton iPhone", ici.filter { !amoi($0) && $0.verdict != "trop" }.sorted { $0.conseille && !$1.conseille })
                huggingFace
                Section {
                    Button(etat.copie ? "Copie en cours" : "Ajouter depuis un fichier") { fichier = true }.disabled(etat.copie)
                } footer: {
                    Text("Tu as déjà un modèle au format GGUF ? Il sera copié dans configmam.")
                }
            }
            .navigationTitle("Modèles")
            .searchable(text: $hf.mots, placement: .navigationBarDrawer(displayMode: .always), prompt: "Chercher un modèle par son nom")
            .autocorrectionDisabled()
            .toolbar {
                Menu("Trier", systemImage: "arrow.up.arrow.down") {
                    Picker("Trier", selection: $hf.tri) { ForEach(HuggingFace.tris, id: \.0) { Text($0.1).tag($0.0) } }
                }
            }
        }
        .onAppear { hf.ouvrir() }
        .sheet(item: $regarde) { d in FeuilleDepot(d: d) { o in payer(o.taille) { hf.installer(o) } } }
        .fileImporter(isPresented: $fichier, allowedContentTypes: [.data]) { r in
            switch r {
            case .success(let u): etat.importer(u)
            case .failure(let e): etat.avis = e.localizedDescription
            }
        }
        .alert("Retirer \(aRetirer?.nom ?? "") ?", isPresented: Binding(get: { aRetirer != nil }, set: { if !$0 { aRetirer = nil } }), presenting: aRetirer) { m in
            Button("Retirer", role: .destructive) {
                t.oublier(m)
                etat.retirer(m.id)
            }
            Button("Annuler", role: .cancel) {}
        } message: { _ in
            Text("Les fichiers seront effacés. Tes discussions et tes créations restent.")
        }
        .alert("Télécharger sans Wi-Fi ?", isPresented: Binding(get: { aPayer != nil }, set: { if !$0 { aPayer = nil } }), presenting: aPayer) { a in
            Button("Télécharger", action: a.suite)
            Button("Annuler", role: .cancel) {}
        } message: { a in
            Text("Il y a \(taille(a.octets)) à recevoir. Ta connexion actuelle peut être décomptée de ton forfait.")
        }
    }

    private struct Achat {
        let octets: Int64
        let suite: () -> Void
    }
    /// Un gros téléchargement hors Wi-Fi se confirme.
    private func payer(_ octets: Int64, _ suite: @escaping () -> Void) {
        if reseau.compte { aPayer = Achat(octets: octets, suite: suite) } else { suite() }
    }

    @ViewBuilder private func cartes(_ titre: String, _ l: [Modele]) -> some View {
        if !l.isEmpty {
            Section(titre) {
                ForEach(l) { m in
                    Carte(m: m, prendre: { payer(m.taille) { t.lancer(m) } }, retirer: { aRetirer = m }) {
                        etat.utiliser(m)
                        ouvrir(m.genre)
                    }
                }
            }
        }
    }

    private var limite: String? {
        switch hf.genre {
        case "voix": "CStudio parle avec la famille ZONOS3 Mini. Les autres voix de Hugging Face ne fonctionnent pas encore ici."
        case "image": "CStudio dessine avec la famille Stable Diffusion 1.5, la seule assez légère pour un téléphone."
        case "libre": "Des modèles dont les refus ont été retirés. Ils peuvent répondre n'importe quoi : garde ton jugement."
        default: nil
        }
    }

    private var huggingFace: some View {
        Section {
            if let limite { Text(limite).font(.subheadline).foregroundStyle(.secondary) }
            ForEach(hf.depots) { d in
                Button { regarde = d } label: { LigneDepot(d: d) }.tint(.primary)
            }
            if hf.charge {
                HStack(spacing: 12) {
                    ProgressView()
                    Text("Recherche sur Hugging Face").foregroundStyle(.secondary)
                }
            } else if let p = hf.panne {
                Text(p)
                Button("Réessayer") { hf.relancer() }
            } else {
                if hf.depots.isEmpty { Text(hf.mots.isEmpty ? "Rien d'autre pour cet iPhone." : "Aucun modèle utilisable ici pour « \(hf.mots) ».") }
                if hf.suite != nil { Button("Voir plus de modèles") { hf.continuer() } }
            }
        } header: {
            Text("Hugging Face")
        } footer: {
            if hf.ecartes > 0 { Text("\(hf.ecartes) autres masqués : trop gros pour cet iPhone, d'un format que CStudio ne lit pas encore, ou à accès restreint.") }
        }
    }
}

private struct Verdict: View {
    let mot: String
    let conseille: Bool

    private var dit: (String, Color) {
        switch mot {
        case "bien": (conseille ? "Conseillé pour cet iPhone" : "À l'aise sur cet iPhone", .green)
        case "juste": ("Juste en mémoire : ferme les autres applications", .orange)
        default: ("Trop gros pour cet iPhone", .red)
        }
    }
    var body: some View {
        Label { Text(dit.0) } icon: { Image(systemName: "circle.fill").imageScale(.small).foregroundStyle(dit.1) }.font(.subheadline)
    }
}

private struct LigneDepot: View {
    let d: Depot

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .top) {
                Text(d.nom).fontWeight(.medium).lineLimit(2)
                Spacer()
                if d.taille > 0 { Text("≈ \(taille(d.taille))").foregroundStyle(.secondary) }
            }
            Text("\(d.auteur), \(compte(d.telechargements)) téléchargements, \(compte(d.aimes)) j'aime").font(.footnote).foregroundStyle(.secondary)
            if !d.verdict.isEmpty { Verdict(mot: d.verdict, conseille: false) }
            if d.fragile { Text("Très petit : il invente souvent.").font(.subheadline).foregroundStyle(.orange) }
        }
        .contentShape(.rect)
    }
}

/// Les versions d'un dépôt que cet iPhone peut utiliser.
private struct FeuilleDepot: View {
    let d: Depot
    let installer: (Offre) -> Void
    @Environment(\.dismiss) private var fermer
    @State private var etat = Etat.commun
    @State private var offres: [Offre]?
    @State private var panne: String?

    var body: some View {
        NavigationStack {
            List {
                Section(d.id) {
                    if let panne { Text(panne).foregroundStyle(.red) }
                    if let offres {
                        if offres.isEmpty { Text("Ce dépôt n'a aucune version que CStudio puisse lancer sur cet iPhone.") }
                        ForEach(offres) { ligne($0) }
                    } else if panne == nil {
                        ProgressView()
                    }
                }
            }
            .navigationTitle(d.nom).navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Fermer") { fermer() } } }
        }
        .task {
            do { offres = try await HuggingFace.commun.offres(d) } catch { panne = error.localizedDescription }
        }
    }

    private func ligne(_ o: Offre) -> some View {
        HStack {
            VStack(alignment: .leading, spacing: 4) {
                Text("\(o.version.isEmpty ? o.nom : o.version), \(taille(o.taille))").fontWeight(.medium)
                Text(o.description).font(.subheadline).foregroundStyle(.secondary)
                Verdict(mot: o.verdict, conseille: o.conseille)
            }
            Spacer()
            if etat.modeles.contains(where: { $0.id == o.id && $0.installe }) {
                Text("Installé").foregroundStyle(.secondary)
            } else {
                Button("Installer") {
                    fermer()
                    installer(o)
                }
                .buttonStyle(.bordered)
            }
        }
    }
}

/// La connexion actuelle est-elle décomptée ?
@MainActor @Observable
private final class Reseau {
    private(set) var compte = false
    @ObservationIgnored private let guet = NWPathMonitor()

    init() {
        guet.pathUpdateHandler = { [weak self] p in
            let c = p.isExpensive || p.isConstrained
            Task { @MainActor in self?.compte = c }
        }
        guet.start(queue: .global())
    }

    deinit { guet.cancel() }
}

private struct Carte: View {
    let m: Modele
    let prendre, retirer, ouvrir: () -> Void
    @State private var t = Telechargeur.commun

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(m.nom).font(.headline)
                Spacer()
                Text(taille(m.taille)).foregroundStyle(.secondary)
            }
            Text(m.description).foregroundStyle(.secondary)
            Verdict(mot: m.verdict, conseille: m.conseille)
            if m.vitesse > 0 { Text("Mesuré ici : \(vitesse(m.vitesse))").font(.subheadline) }
            if let a = t.arrivees[m.id] {
                Jauge(part: a.fait)
                HStack {
                    Text(a.verifie ? "Vérification du fichier" : "\(pourcent(a.fait)) reçus").foregroundStyle(.secondary)
                    Spacer()
                    if !a.verifie { Button("Mettre en pause") { t.pause(m.id) }.buttonStyle(.bordered) }
                }
            } else if m.installe {
                boutons { Button(m.genre == "voix" ? "Lire un texte" : m.genre == "image" ? "Dessiner" : "Discuter", action: ouvrir).buttonStyle(.bordered) }
            } else if m.verdict != "trop" {
                if let p = t.pauses[m.id] {
                    boutons { Button("Reprendre à \(pourcent(p))", action: prendre).buttonStyle(.borderedProminent) }
                } else if m.origine != "catalogue" {
                    boutons { Button("Installer", action: prendre).buttonStyle(.borderedProminent) }
                } else {
                    Button("Installer", action: prendre).buttonStyle(.borderedProminent)
                }
            }
        }
        .padding(.vertical, 6)
    }

    private func boutons(@ViewBuilder _ b: () -> some View) -> some View {
        HStack {
            b()
            Spacer()
            Button("Retirer \(m.nom)", systemImage: "trash", role: .destructive, action: retirer).labelStyle(.iconOnly).buttonStyle(.borderless)
        }
    }
}
