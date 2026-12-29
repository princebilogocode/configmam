import SwiftUI

struct PageImages: View {
    let versModeles: () -> Void
    @State private var etat = Etat.commun
    @State private var texte = ""
    @State private var forme = 0
    @State private var detaillee = false
    @State private var ouverte: Creation?
    @FocusState private var ecrit: Bool

    init(versModeles: @escaping () -> Void) { self.versModeles = versModeles }

    /// Des multiples de 64, autour de la taille que ces modèles ont apprise.
    private var cotes: (Int, Int) {
        let (petit, grand) = detaillee ? (448, 576) : (320, 448)
        switch forme {
        case 1: return (petit, grand)
        case 2: return (grand, petit)
        default: return detaillee ? (512, 512) : (384, 384)
        }
    }

    var body: some View {
        if etat.pret, etat.choisi("image") == nil {
            ContentUnavailableView {
                Text("Dessine avec des mots")
            } description: {
                Text("Décris une image et ton iPhone la crée, sans connexion. Il faut d'abord installer un modèle d'images.")
            } actions: {
                Button("Choisir un modèle d'images", action: versModeles).buttonStyle(.borderedProminent)
            }
        } else {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    TextField("Un renard roux dans une forêt enneigée, lumière du matin", text: $texte, axis: .vertical)
                        .lineLimit(2...6).focused($ecrit).padding(12)
                        .background(Color(.secondarySystemBackground), in: .rect(cornerRadius: 14))
                    if etat.choisi("texte") == nil {
                        Text("Décris l'image en anglais, ou installe un modèle de texte : il traduira pour toi.").font(.footnote).foregroundStyle(.secondary)
                    }
                    Picker("Forme", selection: $forme) {
                        Text("Carré").tag(0)
                        Text("Portrait").tag(1)
                        Text("Paysage").tag(2)
                    }
                    .pickerStyle(.segmented)
                    Toggle("Plus détaillée, plus longue à créer", isOn: $detaillee)
                    if let t = etat.travail, t.genre == "image" {
                        Avancement(t: t)
                        if t.vue > 0 { Fichier(chemin: t.apercu, tour: t.vue).aspectRatio(CGFloat(cotes.0) / CGFloat(cotes.1), contentMode: .fit).clipShape(.rect(cornerRadius: 16)) }
                    } else {
                        Button {
                            ecrit = false
                            etat.peindre(texte.trimmingCharacters(in: .whitespacesAndNewlines), cotes.0, cotes.1) { ouverte = $0 }
                        } label: {
                            Text("Dessiner").frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent).controlSize(.large)
                        .disabled(etat.occupe || texte.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: 10)], spacing: 10) {
                        ForEach(etat.creations.filter { $0.genre == "image" }) { x in
                            Button { ouverte = x } label: {
                                Color.clear.aspectRatio(1, contentMode: .fit).overlay { Fichier(chemin: x.chemin).scaledToFill() }.clipShape(.rect(cornerRadius: 12))
                            }
                            .accessibilityLabel(x.texte)
                        }
                    }
                }
                .padding()
            }
            .scrollDismissesKeyboard(.interactively)
            .sheet(item: $ouverte) { Vue(x: $0) }
        }
    }
}

/// Une image du disque. `tour` change quand le même fichier a été réécrit.
private struct Fichier: View {
    let chemin: String
    var tour = 0
    @State private var image: UIImage?

    var body: some View {
        Group {
            if let image { Image(uiImage: image).resizable() } else { Color(.secondarySystemBackground) }
        }
        .task(id: "\(chemin)\(tour)") {
            let c = chemin
            // Un aperçu relu pendant son écriture est illisible : on garde le précédent.
            if let lue = await Task.detached(operation: { UIImage(contentsOfFile: c) }).value { image = lue }
        }
    }
}

private struct Vue: View {
    let x: Creation
    @Environment(\.dismiss) private var fermer
    @State private var aJeter = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    if let i = UIImage(contentsOfFile: x.chemin) { Image(uiImage: i).resizable().scaledToFit().clipShape(.rect(cornerRadius: 16)) }
                    Text(x.texte)
                    if !x.traduit.isEmpty { Text("Traduit pour le modèle : \(x.traduit)").foregroundStyle(.secondary) }
                    Text("\(x.detail), en \(duree(x.calcul))").font(.footnote).foregroundStyle(.secondary)
                }
                .padding()
            }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Fermer") { fermer() } }
                ToolbarItemGroup(placement: .bottomBar) {
                    ShareLink(item: x.url)
                    Spacer()
                    Button("Effacer", systemImage: "trash", role: .destructive) { aJeter = true }
                }
            }
            .confirmationDialog("Effacer cette image ?", isPresented: $aJeter, titleVisibility: .visible) {
                Button("Effacer", role: .destructive) {
                    fermer()
                    Etat.commun.jeter(x)
                }
            }
        }
    }
}
