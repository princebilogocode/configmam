import Foundation

struct Depot: Identifiable, Equatable {
    let id, nom, auteur, verdict: String
    let taille, telechargements, aimes: Int64
    /// Très petit modèle : il invente souvent.
    let fragile: Bool

    init(_ o: Objet) {
        func n(_ k: String) -> Int64 { (o[k] as? NSNumber)?.int64Value ?? 0 }
        func t(_ k: String) -> String { o[k] as? String ?? "" }
        (id, nom, auteur, verdict) = (t("depot"), t("nom"), t("auteur"), t("verdict"))
        (taille, telechargements, aimes) = (n("taille"), n("telechargements"), n("aimes"))
        fragile = o["fragile"] as? Bool ?? false
    }
}

struct Offre: Identifiable {
    /// Telle que le cœur l'a donnée : elle lui revient sans changement.
    let fiche: Objet
    let version, description, verdict: String
    let taille: Int64
    let conseille: Bool
    var id: String { fiche["id"] as? String ?? "" }
    var nom: String { fiche["nom"] as? String ?? "" }
}

/// L'explorateur : le cœur choisit les adresses et trie les réponses, ici on va seulement les chercher.
@MainActor @Observable
final class HuggingFace {
    static let commun = HuggingFace()
    static let genres = [("texte", "Texte"), ("libre", "Sans censure"), ("voix", "Voix"), ("image", "Images")]
    static let tris = [("tendance", "Tendance"), ("telechargements", "Téléchargements"), ("aimes", "J'aime"), ("recents", "Plus récents")]

    var genre = "texte" { didSet { if genre != oldValue { relancer() } } }
    var tri = "tendance" { didSet { if tri != oldValue { relancer() } } }
    var mots = "" { didSet { if mots != oldValue { relancer(attente: .milliseconds(450)) } } }
    private(set) var depots: [Depot] = []
    private(set) var ecartes = 0
    private(set) var suite: String?
    private(set) var charge = false
    private(set) var panne: String?
    @ObservationIgnored private var vu = false
    @ObservationIgnored private var travail: Task<Void, Never>?

    /// Le genre tel que le cœur le nomme : « sans censure » est du texte.
    var sorte: String { genre == "libre" ? "texte" : genre }

    func ouvrir() { if !vu { relancer() } }

    /// `attente` : laisser finir de taper avant d'interroger le réseau.
    func relancer(attente: Duration = .zero) {
        travail?.cancel()
        (vu, charge, panne) = (true, true, nil)
        travail = Task {
            try? await Task.sleep(for: attente)
            guard !Task.isCancelled else { return }
            (depots, suite, ecartes) = ([], nil, 0)
            await page {
                try await Coeur.demander("chercher", ["genre": self.sorte, "libre": self.genre == "libre", "texte": self.mots, "tri": self.tri]) as? String ?? ""
            }
        }
    }

    func continuer() {
        guard let u = suite, !charge else { return }
        charge = true
        travail = Task { await page { u } }
    }

    private func page(_ adresse: () async throws -> String) async {
        do {
            let (corps, lien, _) = try await lire(try await adresse())
            let r = try await Coeur.demander("trier", ["genre": sorte, "page": corps, "lien": lien]) as? Objet ?? [:]
            guard !Task.isCancelled else { return }
            let connus = Set(depots.map(\.id))
            depots += (r["depots"] as? [Objet] ?? []).map(Depot.init).filter { !connus.contains($0.id) }
            ecartes += r["ecartes"] as? Int ?? 0
            suite = r["suite"] as? String
            charge = false
        } catch {
            // Une recherche plus récente a pris la place de celle-ci.
            guard !Task.isCancelled else { return }
            (panne, charge, vu) = (error.localizedDescription, false, false)
        }
    }

    func offres(_ d: Depot) async throws -> [Offre] {
        let u = try await Coeur.demander("depot", ["depot": d.id]) as? String ?? ""
        let r = try await Coeur.demander("offres", ["genre": sorte, "page": try await lire(u).0]) as? Objet
        return (r?["offres"] as? [Objet] ?? []).map {
            Offre(
                fiche: $0["fiche"] as? Objet ?? [:], version: $0["version"] as? String ?? "", description: $0["description"] as? String ?? "", verdict: $0["verdict"] as? String ?? "",
                taille: ($0["taille"] as? NSNumber)?.int64Value ?? 0, conseille: $0["conseille"] as? Bool ?? false)
        }
    }

    /// Ajoute le modèle à la liste et lance son téléchargement. Une image est d'abord reconnue sur son premier mégaoctet.
    func installer(_ o: Offre) {
        Etat.commun.faire { [self] in
            if o.fiche["genre"] as? String == "image", let f = (o.fiche["fichiers"] as? [Objet])?.first {
                let nom = f["nom"] as? String ?? ""
                guard let tete = try await Coeur.demander("entete", ["nom": nom]) as? String else { return }
                try await lire(f["adresse"] as? String ?? "", debut: true).2.write(to: URL(filePath: tete))
                _ = try await Coeur.demander("reconnaitre", ["nom": nom, "taille": f["taille"] ?? 0])
            }
            let id = (try await Coeur.demander("ajouter", ["fiche": o.fiche]) as? Objet)?["id"] as? String
            try await Etat.commun.lireModeles()
            if let m = Etat.commun.modeles.first(where: { $0.id == id }) { Telechargeur.commun.lancer(m) }
        }
    }

    /// La page, l'en-tête qui annonce la suivante, et les octets bruts.
    private func lire(_ adresse: String, debut: Bool = false) async throws -> (String, String, Data) {
        guard let u = URL(string: adresse) else { throw Refus(phrase: "Adresse invalide.") }
        var q = URLRequest(url: u, timeoutInterval: 30)
        if debut { q.setValue("bytes=0-1048575", forHTTPHeaderField: "Range") }
        guard let (d, r) = try? await URLSession.shared.data(for: q), let r = r as? HTTPURLResponse, r.statusCode == (debut ? 206 : 200) else {
            throw Refus(phrase: "Hugging Face ne répond pas. Vérifie ta connexion.")
        }
        return (debut ? "" : String(decoding: d, as: UTF8.self), r.value(forHTTPHeaderField: "Link") ?? "", d)
    }
}
