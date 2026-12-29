import SwiftUI

/// Un des fichiers d'un modèle.
struct Piece: Equatable {
    let chemin, adresse, sha256: String
    let taille: Int64
}

/// `genre` : texte, voix ou image. `origine` : catalogue, hf ou fichier.
struct Modele: Identifiable, Equatable {
    let id, nom, description, genre, origine, verdict: String
    let taille: Int64
    let pieces: [Piece]
    let installe, conseille, libre: Bool
    let vitesse: Double

    init(_ o: Objet) {
        func t(_ k: String) -> String { o[k] as? String ?? "" }
        (id, nom, description) = (t("id"), t("nom"), t("description"))
        (genre, origine, verdict) = (t("genre"), t("origine"), t("verdict"))
        pieces = (o["fichiers"] as? [Objet] ?? []).map {
            Piece(chemin: $0["chemin"] as? String ?? "", adresse: $0["adresse"] as? String ?? "", sha256: $0["sha256"] as? String ?? "", taille: ($0["taille"] as? NSNumber)?.int64Value ?? 0)
        }
        libre = o["libre"] as? Bool ?? false
        taille = (o["taille"] as? NSNumber)?.int64Value ?? 0
        installe = o["installe"] as? Bool ?? false
        conseille = o["conseille"] as? Bool ?? false
        vitesse = o["vitesse"] as? Double ?? 0
    }
}

struct Message: Identifiable {
    let id = UUID()
    let deMoi: Bool
    let texte, reflexion: String
    let vitesse: Double
}

struct Discussion {
    /// Zéro tant que le cœur ne l'a pas enregistrée.
    var id: UInt64
    var messages: [Message]
}

struct Entree: Identifiable {
    let id: UInt64
    let titre: String
    let quand: Date
}

struct Direct {
    var phase = "chargement"
    var lu = 0.0
    var texte = ""
    var reflexion = ""
    var vitesse = 0.0
}

/// Une voix ou une image en cours de création.
struct Travail {
    let genre: String
    var phase = "chargement"
    var fait = 0.0
    var vue = 0
    var apercu = ""
}

struct Creation: Identifiable, Equatable {
    let fichier, chemin, genre, texte, traduit, detail: String
    let duree, calcul: Double
    var id: String { fichier }
    var url: URL { URL(filePath: chemin) }

    init(_ o: Objet) {
        func t(_ k: String) -> String { o[k] as? String ?? "" }
        (fichier, chemin, genre) = (t("fichier"), t("chemin"), t("genre"))
        (texte, traduit, detail) = (t("texte"), t("traduit"), t("detail"))
        (duree, calcul) = (o["duree"] as? Double ?? 0, o["calcul"] as? Double ?? 0)
    }
}

struct Voix: Identifiable, Hashable {
    let nom, description: String
    var id: String { nom }
}

struct Reglages: Equatable {
    var modele = ""
    var modeleVoix = ""
    var modeleImage = ""
    var voix = ""
    var consignes = ""
    var temperature = 0.7
    var reflechir = false
    var longueur = 1024.0
}

/// Ce que les écrans montrent.
@MainActor @Observable
final class Etat {
    static let commun = Etat()

    private(set) var pret = false
    private(set) var modeles: [Modele] = []
    private(set) var reglages = Reglages()
    private(set) var discussions: [Entree] = []
    private(set) var ouverte: Discussion?
    private(set) var direct: Direct?
    private(set) var travail: Travail?
    private(set) var creations: [Creation] = []
    private(set) var voix: [Voix] = []
    private(set) var humeurs: [String] = []
    private(set) var copie = false
    /// Une phrase à montrer.
    var avis: String?

    /// Un seul calcul à la fois : la mémoire d'un téléphone n'en permet pas deux.
    var occupe: Bool { direct != nil || travail != nil }

    func installes(_ genre: String) -> [Modele] { modeles.filter { $0.installe && $0.genre == genre } }

    /// Le modèle réglé pour ce genre, sinon le premier installé : la même règle que le cœur.
    func choisi(_ genre: String) -> Modele? {
        let id = genre == "voix" ? reglages.modeleVoix : genre == "image" ? reglages.modeleImage : reglages.modele
        let l = installes(genre)
        return l.first { $0.id == id } ?? l.first
    }

    /// Laissé libre sur l'iPhone.
    nonisolated static let reserve: Int64 = 1_000_000_000

    /// Le dossier privé de l'application. Les modèles se retéléchargent : inutile de remplir iCloud avec.
    nonisolated static let dossier: URL = {
        var d = URL.applicationSupportDirectory.appending(path: "configmam", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
        var v = URLResourceValues()
        v.isExcludedFromBackup = true
        try? d.setResourceValues(v)
        return d
    }()

    nonisolated static var libre: Int64 {
        let v = try? URL.homeDirectory.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
        return v?.volumeAvailableCapacityForImportantUsage ?? 0
    }

    func faire(_ bloc: @escaping () async throws -> Void) {
        Task {
            do { try await bloc() } catch { avis = error.localizedDescription }
        }
    }

    func demarrer() {
        guard !pret else { return }
        faire { [self] in
            _ = try await Coeur.demander("demarrer", ["dossier": Self.dossier.path(percentEncoded: false)])
            try await lireReglages()
            try await lireModeles()
            try await lireDiscussions()
            try await lireCreations()
            let v = try await Coeur.demander("voix") as? Objet
            voix = (v?["voix"] as? [Objet] ?? []).map { Voix(nom: $0["nom"] as? String ?? "", description: $0["description"] as? String ?? "") }
            humeurs = v?["humeurs"] as? [String] ?? []
            pret = true
            Telechargeur.commun.reprendreSuivi()
        }
    }

    func lireModeles() async throws {
        modeles = (try await Coeur.demander("modeles") as? [Objet] ?? []).map(Modele.init)
    }

    private func lireReglages() async throws {
        guard let o = try await Coeur.demander("reglages") as? Objet else { return }
        reglages = Reglages(
            modele: o["modele"] as? String ?? "", modeleVoix: o["modele_voix"] as? String ?? "", modeleImage: o["modele_image"] as? String ?? "", voix: o["voix"] as? String ?? "", consignes: o["consignes"] as? String ?? "", temperature: o["temperature"] as? Double ?? 0.7,
            reflechir: o["reflechir"] as? Bool ?? false, longueur: o["longueur"] as? Double ?? 1024)
    }

    private func ecrire(_ nom: String, _ valeur: Any) async throws {
        _ = try await Coeur.demander("regler", ["valeurs": [nom: valeur]])
        try await lireReglages()
    }

    private func lireDiscussions() async throws {
        discussions = (try await Coeur.demander("discussions") as? [Objet] ?? []).map {
            Entree(id: ($0["id"] as? NSNumber)?.uint64Value ?? 0, titre: $0["title"] as? String ?? "", quand: Date(timeIntervalSince1970: ($0["at"] as? Double ?? 0) / 1000))
        }
    }

    private func lireDiscussion(_ id: UInt64) async throws {
        let o = try await Coeur.demander("discussion", ["id": id]) as? Objet
        ouverte = Discussion(id: id, messages: (o?["msgs"] as? [Objet] ?? []).map {
            Message(deMoi: $0["user"] as? Bool ?? false, texte: $0["text"] as? String ?? "", reflexion: $0["think"] as? String ?? "", vitesse: $0["speed"] as? Double ?? 0)
        })
    }

    private func lireCreations() async throws {
        creations = (try await Coeur.demander("creations") as? [Objet] ?? []).map(Creation.init)
    }

    func utiliser(_ m: Modele) { regler(m.genre == "voix" ? "modele_voix" : m.genre == "image" ? "modele_image" : "modele", m.id) }

    func dire(_ texte: String, humeur: String, vitesse: Double, fini: @escaping (Creation) -> Void) {
        creer("voix", "dire", ["texte": texte, "voix": reglages.voix, "humeur": humeur, "vitesse": vitesse], fini)
    }

    func peindre(_ texte: String, _ largeur: Int, _ hauteur: Int, fini: @escaping (Creation) -> Void) {
        creer("image", "peindre", ["texte": texte, "largeur": largeur, "hauteur": hauteur], fini)
    }

    private func creer(_ genre: String, _ action: String, _ avec: Objet, _ fini: @escaping (Creation) -> Void) {
        guard !occupe else { return }
        travail = Travail(genre: genre)
        faire { [self] in
            defer { travail = nil }
            _ = try await Coeur.demander(action, avec)
            while let t = try await Coeur.demander("suivre") as? Objet {
                if t["phase"] as? String == "fini" {
                    if let e = t["erreur"] as? String, !e.isEmpty { throw Refus(phrase: e) }
                    try await lireCreations()
                    if let c = creations.first(where: { $0.fichier == t["fichier"] as? String }) { fini(c) }
                    return
                }
                travail = Travail(genre: genre, phase: t["phase"] as? String ?? "", fait: t["fait"] as? Double ?? 0, vue: t["vue"] as? Int ?? 0, apercu: t["apercu"] as? String ?? "")
                try await Task.sleep(for: .milliseconds(150))
            }
        }
    }

    func jeter(_ c: Creation) {
        faire { [self] in
            _ = try await Coeur.demander("jeter", ["fichier": c.fichier])
            try await lireCreations()
        }
    }

    func rafraichir() { faire { [self] in try await lireModeles() } }
    func regler(_ nom: String, _ valeur: Any) { faire { [self] in try await ecrire(nom, valeur) } }
    func liberer() { faire { _ = try await Coeur.demander("liberer") } }
    func arreter() { faire { _ = try await Coeur.demander("arreter") } }
    func nouvelle() { if direct == nil { ouverte = nil } }
    func ouvrir(_ id: UInt64) { faire { [self] in if direct == nil { try await lireDiscussion(id) } } }

    func effacer(_ id: UInt64) {
        faire { [self] in
            _ = try await Coeur.demander("effacer", ["id": id])
            if ouverte?.id == id { ouverte = nil }
            try await lireDiscussions()
        }
    }

    func retirer(_ id: String) {
        faire { [self] in
            _ = try await Coeur.demander("retirer", ["id": id])
            try await lireModeles()
        }
    }

    func demander(_ texte: String) {
        let texte = texte.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !occupe, !texte.isEmpty else { return }
        // Tout de suite, avant même que le cœur réponde : le message doit apparaître sous le doigt.
        let avant = ouverte
        ouverte = Discussion(id: avant?.id ?? 0, messages: (avant?.messages ?? []) + [Message(deMoi: true, texte: texte, reflexion: "", vitesse: 0)])
        direct = Direct()
        faire { [self] in
            defer { direct = nil }
            var d: Objet = ["texte": texte]
            if let id = avant?.id { d["id"] = id }
            let id: UInt64
            do {
                id = ((try await Coeur.demander("demander", d) as? Objet)?["id"] as? NSNumber)?.uint64Value ?? 0
            } catch {
                ouverte = avant
                throw error
            }
            var erreur = ""
            while let l = try await Coeur.demander("lire") as? Objet {
                if l["phase"] as? String == "fini" {
                    erreur = l["erreur"] as? String ?? ""
                    break
                }
                direct = Direct(phase: l["phase"] as? String ?? "", lu: l["lu"] as? Double ?? 0, texte: l["texte"] as? String ?? "", reflexion: l["reflexion"] as? String ?? "", vitesse: l["vitesse"] as? Double ?? 0)
                try await Task.sleep(for: .milliseconds(90))
            }
            try await lireDiscussion(id)
            try await lireDiscussions()
            try await lireModeles()
            if !erreur.isEmpty { avis = erreur }
        }
    }

    /// Un fichier GGUF choisi par l'utilisateur : copié, puis examiné par le moteur avant d'apparaître.
    func importer(_ source: URL) {
        guard !copie else { return }
        copie = true
        let pris = Set(modeles.map(\.id))
        faire { [self] in
            defer { copie = false }
            let id = try await Task.detached { try Self.copier(source, pris) }.value
            let genre = (try await Coeur.demander("examiner", ["id": id]) as? Objet)?["genre"] as? String
            try await lireModeles()
            try await ecrire(genre == "image" ? "modele_image" : "modele", id)
            avis = "Modèle ajouté."
        }
    }

    nonisolated private static func copier(_ source: URL, _ pris: Set<String>) throws -> String {
        let ouvert = source.startAccessingSecurityScopedResource()
        defer { if ouvert { source.stopAccessingSecurityScopedResource() } }
        guard source.pathExtension.lowercased() == "gguf" else { throw Refus(phrase: "Choisis un fichier de modèle, au format GGUF.") }
        let taille = Int64((try? source.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0)
        guard taille + reserve < libre else { throw Refus(phrase: "Il n'y a pas assez de place pour copier ce modèle.") }
        var base = String(source.deletingPathExtension().lastPathComponent.map { $0.isLetter || $0.isNumber || "-_.".contains($0) ? $0 : "-" }.prefix(80))
        while base.hasPrefix(".") { base.removeFirst() }
        if base.isEmpty { base = "modele" }
        var (id, n) = (base, 1)
        while true {
            guard let p = try Coeur.demande("chemin", ["id": id]) as? String else { throw Refus(phrase: "Nom invalide.") }
            if !pris.contains(id), !FileManager.default.fileExists(atPath: p) {
                try FileManager.default.copyItem(at: source, to: URL(filePath: p))
                return id
            }
            (id, n) = ("\(base)-\(n)", n + 1)
        }
    }
}
