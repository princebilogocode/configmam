import SwiftUI

/// Trois usages, un seul moteur : discuter, lire à voix haute, dessiner.
struct PageCStudio: View {
    @Binding var mode: String
    let versModeles: () -> Void
    @State private var etat = Etat.commun

    init(mode: Binding<String>, versModeles: @escaping () -> Void) {
        _mode = mode
        self.versModeles = versModeles
    }

    var body: some View {
        VStack(spacing: 0) {
            Picker("Usage", selection: $mode) {
                Text("Discuter").tag("texte")
                Text("Voix").tag("voix")
                Text("Images").tag("image")
            }
            .pickerStyle(.segmented).padding(.horizontal).padding(.vertical, 6)
            switch mode {
            case "voix": PageVoix(versModeles: versModeles)
            case "image": PageImages(versModeles: versModeles)
            default: PageDiscussion(versModeles: versModeles)
            }
        }
        // L'écran reste allumé pendant un calcul : en veille, iOS le suspend.
        .onChange(of: etat.occupe) { _, occupe in UIApplication.shared.isIdleTimerDisabled = occupe }
    }
}

private struct PageDiscussion: View {
    let versModeles: () -> Void
    @State private var etat = Etat.commun
    @State private var texte = ""
    @State private var historique = false
    @State private var reglages = false
    @FocusState private var ecrit: Bool

    var body: some View {
        NavigationStack {
            contenu
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) { Button("Discussions enregistrées", systemImage: "list.bullet") { historique = true } }
                    ToolbarItem(placement: .principal) { choix }
                    ToolbarItemGroup(placement: .topBarTrailing) {
                        Button("Réglages de la réponse", systemImage: "slider.horizontal.3") { reglages = true }
                        Button("Nouvelle discussion", systemImage: "square.and.pencil") { etat.nouvelle() }.disabled(etat.direct != nil)
                    }
                }
        }
        .sheet(isPresented: $historique) { Historique() }
        .sheet(isPresented: $reglages) { FeuilleReglages(r: etat.reglages) }
    }

    @ViewBuilder private var contenu: some View {
        if !etat.pret {
            Color.clear
        } else if etat.installes("texte").isEmpty {
            ContentUnavailableView {
                Text("Une IA dans ton iPhone")
            } description: {
                Text("Elle répond sans connexion et rien ne sort de l'appareil. Il faut d'abord installer un modèle.")
            } actions: {
                Button("Choisir un modèle", action: versModeles).buttonStyle(.borderedProminent)
            }
        } else {
            Group {
                if let d = etat.ouverte {
                    fil(d)
                } else {
                    ContentUnavailableView { Text("Pose ta question") } description: { Text("La réponse se calcule ici, même en mode avion.") }
                }
            }
            .safeAreaInset(edge: .bottom) { saisie }
        }
    }

    private func fil(_ d: Discussion) -> some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 16) {
                ForEach(d.messages) { UnMessage(m: $0) }
                if let v = etat.direct { EnDirect(d: v) }
            }
            .padding()
        }
        // Reste collé en bas pendant que la réponse s'écrit.
        .defaultScrollAnchor(.bottom)
        .scrollDismissesKeyboard(.interactively)
    }

    private var choix: some View {
        Menu {
            ForEach(etat.installes("texte")) { m in
                Button { etat.regler("modele", m.id) } label: {
                    if m.id == etat.choisi("texte")?.id { Label(m.nom, systemImage: "checkmark") } else { Text(m.nom) }
                }
            }
            Divider()
            Button("Gérer les modèles", action: versModeles)
        } label: {
            HStack(spacing: 4) {
                Text(etat.choisi("texte")?.nom ?? "Aucun modèle").fontWeight(.semibold).lineLimit(1)
                Image(systemName: "chevron.down").imageScale(.small)
            }
        }
        .disabled(etat.occupe)
    }

    private var saisie: some View {
        HStack(alignment: .bottom, spacing: 8) {
            TextField("Ton message", text: $texte, axis: .vertical)
                .lineLimit(1...6).focused($ecrit)
                .padding(.horizontal, 16).padding(.vertical, 11)
                .background(Color(.secondarySystemBackground), in: .rect(cornerRadius: 22))
            if etat.direct != nil {
                Button("Arrêter la réponse", systemImage: "stop.fill") { etat.arreter() }.buttonStyle(Rond())
            } else {
                Button("Envoyer", systemImage: "arrow.up") {
                    etat.demander(texte)
                    texte = ""
                }
                .buttonStyle(Rond())
                .disabled(etat.occupe || texte.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(.horizontal).padding(.vertical, 8)
        .background(.bar)
    }
}

private struct Rond: ButtonStyle {
    @Environment(\.isEnabled) private var actif

    func makeBody(configuration c: Configuration) -> some View {
        c.label.labelStyle(.iconOnly).fontWeight(.semibold).foregroundStyle(actif ? Color(.systemBackground) : .secondary)
            .frame(width: 44, height: 44)
            .background(actif ? Color.accentColor : Color(.tertiarySystemFill), in: .circle)
            .opacity(c.isPressed ? 0.7 : 1)
    }
}

private struct UnMessage: View {
    let m: Message

    var body: some View {
        if m.deMoi {
            Text(m.texte).textSelection(.enabled)
                .padding(.horizontal, 14).padding(.vertical, 10)
                .background(Color.accentColor.opacity(0.18), in: .rect(cornerRadius: 20))
                .frame(maxWidth: .infinity, alignment: .trailing).padding(.leading, 48)
        } else {
            VStack(alignment: .leading, spacing: 8) {
                if !m.reflexion.isEmpty { Reflexion(texte: m.reflexion) }
                TexteMisEnForme(texte: m.texte)
                HStack(spacing: 12) {
                    Button("Copier la réponse", systemImage: "doc.on.doc") { UIPasteboard.general.string = m.texte }.labelStyle(.iconOnly).frame(minWidth: 44, minHeight: 32, alignment: .leading)
                    if m.vitesse > 0 { Text(vitesse(m.vitesse)) }
                }
                .font(.footnote).foregroundStyle(.secondary)
            }
        }
    }
}

private struct EnDirect: View {
    let d: Direct

    private var etape: String? {
        switch d.phase {
        case "chargement": "Chargement du modèle"
        case "lecture": "Lecture de la question, \(pourcent(d.lu))"
        default: d.texte.isEmpty ? "Réflexion" : nil
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if d.texte.isEmpty, !d.reflexion.isEmpty { Text(String(d.reflexion.suffix(220))).font(.callout).italic().foregroundStyle(.secondary) }
            if !d.texte.isEmpty { TexteMisEnForme(texte: d.texte) }
            if let etape { Text(etape).foregroundStyle(.secondary) } else if d.vitesse > 0 { Text(vitesse(d.vitesse)).font(.footnote).foregroundStyle(.secondary) }
        }
    }
}

private struct Reflexion: View {
    let texte: String
    @State private var ouverte = false

    var body: some View {
        DisclosureGroup("Réflexion", isExpanded: $ouverte) {
            Text(texte).font(.callout).italic().foregroundStyle(.secondary).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
        }
        .font(.callout)
    }
}

/// Titres, listes, gras et code : ce que les petits modèles écrivent vraiment.
private struct TexteMisEnForme: View {
    let texte: String

    private func ligne(_ l: Substring) -> AttributedString {
        var l = String(l)
        if let r = l.range(of: #"^\s*[*-]\s+"#, options: .regularExpression) { l.replaceSubrange(r, with: "•  ") }
        return (try? AttributedString(markdown: l, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(l)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(texte.components(separatedBy: "```").enumerated()), id: \.offset) { i, bloc in
                if i % 2 == 1 {
                    ScrollView(.horizontal, showsIndicators: false) {
                        Text(bloc.drop { $0 != "\n" }.trimmingCharacters(in: .newlines)).font(.footnote.monospaced()).padding(12)
                    }
                    .background(Color(.secondarySystemBackground), in: .rect(cornerRadius: 8))
                } else {
                    ForEach(Array(bloc.split(separator: "\n").enumerated()), id: \.offset) { _, l in
                        if l.hasPrefix("#") { Text(ligne(l.drop { $0 == "#" || $0 == " " })).font(.headline).padding(.top, 4) } else { Text(ligne(l)) }
                    }
                }
            }
        }
        .textSelection(.enabled)
    }
}

private struct Historique: View {
    @Environment(\.dismiss) private var fermer
    @State private var etat = Etat.commun

    var body: some View {
        NavigationStack {
            List {
                ForEach(etat.discussions) { d in
                    Button {
                        etat.ouvrir(d.id)
                        fermer()
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(d.titre).lineLimit(1).foregroundStyle(Color.primary)
                            Text(d.quand, format: .relative(presentation: .named)).font(.footnote).foregroundStyle(.secondary)
                        }
                    }
                }
                .onDelete { $0.map { etat.discussions[$0].id }.forEach(etat.effacer) }
            }
            .overlay { if etat.discussions.isEmpty { ContentUnavailableView { Text("Aucune discussion") } description: { Text("Elles restent sur cet iPhone.") } } }
            .navigationTitle("Discussions")
            .toolbar {
                ToolbarItem(placement: .topBarLeading) { EditButton() }
                ToolbarItem(placement: .confirmationAction) { Button("Fermer") { fermer() } }
            }
        }
    }
}

private struct FeuilleReglages: View {
    @State var r: Reglages
    @Environment(\.dismiss) private var fermer
    @State private var etat = Etat.commun

    var body: some View {
        NavigationStack {
            Form {
                Section("Consignes permanentes") {
                    TextField("Réponds toujours en français, en peu de mots.", text: $r.consignes, axis: .vertical).lineLimit(2...6)
                }
                Section {
                    Toggle("Réfléchir avant de répondre", isOn: $r.reflechir)
                } footer: {
                    Text("Souvent plus juste, nettement plus long.")
                }
                Section {
                    LabeledContent("Créativité", value: r.temperature.formatted(.number.precision(.fractionLength(1))))
                    Slider(value: $r.temperature, in: 0...1.5, step: 0.1) { Text("Créativité") }
                    LabeledContent("Longueur maximale", value: "\(Int(r.longueur)) tokens")
                    Slider(value: $r.longueur, in: 256...4096, step: 256) { Text("Longueur maximale") }
                }
            }
            .navigationTitle("Réglages de la réponse")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("OK") { fermer() } } }
        }
        .onDisappear {
            let avant = etat.reglages
            if r.consignes != avant.consignes { etat.regler("consignes", r.consignes) }
            if r.reflechir != avant.reflechir { etat.regler("reflechir", r.reflechir) }
            if r.temperature != avant.temperature { etat.regler("temperature", (r.temperature * 10).rounded() / 10) }
            if r.longueur != avant.longueur { etat.regler("longueur", Int(r.longueur)) }
        }
    }
}
