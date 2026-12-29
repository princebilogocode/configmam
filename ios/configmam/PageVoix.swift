import AVFoundation
import SwiftUI

/// Un seul son à la fois.
@MainActor @Observable
final class Lecteur: NSObject, AVAudioPlayerDelegate {
    static let commun = Lecteur()
    private(set) var fichier: String?
    private(set) var joue = false
    @ObservationIgnored private var lecteur: AVAudioPlayer?

    func basculer(_ c: Creation) {
        if let l = lecteur, fichier == c.fichier {
            if joue { l.pause() } else { l.play() }
            joue.toggle()
            return
        }
        arreter()
        do {
            // Même quand le bouton silencieux de l'iPhone est mis : la lecture est demandée exprès.
            try AVAudioSession.sharedInstance().setCategory(.playback, mode: .spokenAudio)
            try AVAudioSession.sharedInstance().setActive(true)
            let l = try AVAudioPlayer(contentsOf: c.url)
            l.delegate = self
            l.play()
            (lecteur, fichier, joue) = (l, c.fichier, true)
        } catch {
            Etat.commun.avis = "Ce son ne peut pas être lu."
        }
    }

    func arreter() {
        lecteur?.stop()
        (lecteur, fichier, joue) = (nil, nil, false)
    }

    nonisolated func audioPlayerDidFinishPlaying(_ p: AVAudioPlayer, successfully ok: Bool) {
        Task { @MainActor in arreter() }
    }
}

/// Où en est la voix ou l'image demandée, avec de quoi l'arrêter.
struct Avancement: View {
    let t: Travail

    private var mot: String {
        switch t.phase {
        case "traduction": "Traduction de la description en anglais"
        case "chargement": "Chargement du modèle"
        case "finition": "Finition, \(pourcent(t.fait))"
        default: t.genre == "image" ? "Dessin, \(pourcent(t.fait))" : "Création du son, \(pourcent(t.fait))"
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Jauge(part: t.fait)
            HStack {
                Text(mot).foregroundStyle(.secondary)
                Spacer()
                Button("Arrêter") { Etat.commun.arreter() }.buttonStyle(.bordered)
            }
        }
    }
}

struct PageVoix: View {
    let versModeles: () -> Void
    @State private var etat = Etat.commun
    @State private var lecteur = Lecteur.commun
    @State private var texte = ""
    @State private var humeur = ""
    @State private var vitesse = 1.0
    @FocusState private var ecrit: Bool

    init(versModeles: @escaping () -> Void) { self.versModeles = versModeles }

    private var voix: Binding<String> {
        Binding(get: { etat.voix.contains { $0.nom == etat.reglages.voix } ? etat.reglages.voix : etat.voix.first?.nom ?? "" }, set: { etat.regler("voix", $0) })
    }

    var body: some View {
        if etat.pret, etat.choisi("voix") == nil {
            ContentUnavailableView {
                Text("Fais lire tes textes")
            } description: {
                Text("Douze voix en six langues, avec des émotions. Tout se calcule dans l'iPhone. Il faut d'abord installer une voix.")
            } actions: {
                Button("Choisir une voix", action: versModeles).buttonStyle(.borderedProminent)
            }
        } else {
            List {
                Section {
                    TextField("Écris ou colle le texte à lire", text: $texte, axis: .vertical).lineLimit(4...10).focused($ecrit)
                    Picker("Voix", selection: voix) { ForEach(etat.voix) { Text("\($0.nom), \($0.description)").tag($0.nom) } }
                    Picker("Ton", selection: $humeur) {
                        Text("Naturel").tag("")
                        ForEach(etat.humeurs, id: \.self) { Text($0.capitalized).tag($0) }
                    }
                    LabeledContent("Vitesse \(vitesse.formatted(.number.precision(.fractionLength(1))))") { Slider(value: $vitesse, in: 0.6...1.6, step: 0.1) { Text("Vitesse") } }
                    if let t = etat.travail, t.genre == "voix" {
                        Avancement(t: t)
                    } else {
                        Button("Lire à voix haute") {
                            ecrit = false
                            lecteur.arreter()
                            etat.dire(String(texte.trimmingCharacters(in: .whitespacesAndNewlines).prefix(20_000)), humeur: humeur, vitesse: vitesse) { lecteur.basculer($0) }
                        }
                        .disabled(etat.occupe || texte.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                }
                Section {
                    ForEach(etat.creations.filter { $0.genre == "voix" }) { x in
                        let enCours = lecteur.fichier == x.fichier && lecteur.joue
                        HStack(spacing: 12) {
                            Button(enCours ? "Mettre en pause" : "Écouter", systemImage: enCours ? "pause.fill" : "play.fill") { lecteur.basculer(x) }.labelStyle(.iconOnly).buttonStyle(.bordered)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(x.texte).lineLimit(2)
                                Text("\(x.detail), \(duree(x.duree)) de son créées en \(duree(x.calcul))").font(.footnote).foregroundStyle(.secondary)
                            }
                            Spacer()
                            ShareLink("Partager", item: x.url).labelStyle(.iconOnly).buttonStyle(.borderless)
                        }
                        .swipeActions {
                            Button("Effacer", role: .destructive) {
                                if lecteur.fichier == x.fichier { lecteur.arreter() }
                                etat.jeter(x)
                            }
                        }
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
        }
    }
}
