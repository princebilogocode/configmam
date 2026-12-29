import CryptoKit
import Foundation

/// Un téléchargement tel que l'écran le montre.
struct Avance {
    var fait: Double
    var verifie = false
}

/// Confie les téléchargements au système : ils continuent quand l'application est suspendue, et reprennent après une coupure.
@MainActor @Observable
final class Telechargeur: NSObject {
    static let commun = Telechargeur()

    /// En cours, par modèle.
    private(set) var arrivees: [String: Avance] = [:]
    /// En pause : la part déjà reçue.
    private(set) var pauses: [String: Double] = (UserDefaults.standard.dictionary(forKey: "pauses") as? [String: Double]) ?? [:] {
        didSet { UserDefaults.standard.set(pauses, forKey: "pauses") }
    }
    /// À appeler quand le système a réveillé l'application pour ses téléchargements.
    @ObservationIgnored var reveil: (() -> Void)?

    @ObservationIgnored private lazy var session: URLSession = {
        let c = URLSessionConfiguration.background(withIdentifier: "io.github.princebilogocode.configmam.modeles")
        c.isDiscretionary = false
        c.sessionSendsLaunchEvents = true
        return URLSession(configuration: c, delegate: self, delegateQueue: nil)
    }()

    /// Octets reçus, par modèle puis par fichier.
    @ObservationIgnored private var octets: [String: [Int: Int64]] = [:]

    /// Une tâche porte le modèle et le numéro du fichier : « id#2 ».
    nonisolated private static func cle(_ t: URLSessionTask) -> (id: String, rang: Int)? {
        guard let d = t.taskDescription, let i = d.lastIndex(of: "#"), let n = Int(d[d.index(after: i)...]) else { return nil }
        return (String(d[..<i]), n)
    }
    nonisolated private static func reprise(_ id: String, _ rang: Int) -> URL { Etat.dossier.appending(path: "\(id)#\(rang).reprise") }
    nonisolated private static func present(_ p: Piece) -> Bool {
        ((try? FileManager.default.attributesOfItem(atPath: p.chemin))?[.size] as? NSNumber)?.int64Value == p.taille
    }

    /// Retrouve les téléchargements lancés avant la dernière fermeture.
    func reprendreSuivi() {
        Task {
            for t in await session.allTasks where t.state == .running {
                guard let c = Self.cle(t) else { continue }
                octets[c.id, default: [:]][c.rang] = t.countOfBytesReceived
                if arrivees[c.id] == nil { arrivees[c.id] = Avance(fait: 0) }
            }
        }
    }

    func lancer(_ m: Modele) {
        guard arrivees[m.id] == nil else { return }
        if m.pieces.allSatisfy(Self.present) { return Etat.commun.rafraichir() }
        guard m.taille + Etat.reserve < Etat.libre else {
            Etat.commun.avis = "Il n'y a pas assez de place pour \(m.nom). Libère du stockage puis réessaie."
            return
        }
        arrivees[m.id] = Avance(fait: pauses.removeValue(forKey: m.id) ?? 0)
        octets[m.id] = [:]
        for (i, p) in m.pieces.enumerated() {
            if Self.present(p) {
                octets[m.id]?[i] = p.taille
                continue
            }
            guard let u = URL(string: p.adresse) else { continue }
            let r = Self.reprise(m.id, i)
            let t = (try? Data(contentsOf: r)).map { session.downloadTask(withResumeData: $0) } ?? session.downloadTask(with: u)
            try? FileManager.default.removeItem(at: r)
            t.taskDescription = "\(m.id)#\(i)"
            t.countOfBytesClientExpectsToReceive = p.taille
            t.resume()
        }
    }

    func pause(_ id: String) {
        Task { await arreter(id) }
    }

    private func arreter(_ id: String) async {
        let fait = arrivees.removeValue(forKey: id)?.fait ?? 0
        for t in await session.allTasks {
            guard let c = Self.cle(t), c.id == id, let t = t as? URLSessionDownloadTask else { continue }
            if let d = await t.cancelByProducingResumeData() { try? d.write(to: Self.reprise(id, c.rang)) }
        }
        pauses[id] = fait
    }

    func oublier(_ m: Modele) {
        pauses[m.id] = nil
        for i in m.pieces.indices { try? FileManager.default.removeItem(at: Self.reprise(m.id, i)) }
    }

    /// Un fichier est arrivé : vérifié, rangé, puis le modèle est prêt si c'était le dernier.
    private func ranger(_ id: String, _ rang: Int, _ ici: URL) async {
        // L'application vient peut-être d'être réveillée : le cœur doit être prêt avant de ranger le modèle.
        Etat.commun.demarrer()
        while !Etat.commun.pret { try? await Task.sleep(for: .milliseconds(100)) }
        guard let m = Etat.commun.modeles.first(where: { $0.id == id }), m.pieces.indices.contains(rang) else {
            try? FileManager.default.removeItem(at: ici)
            return finir(id, "Ce modèle n'est plus proposé.")
        }
        let p = m.pieces[rang]
        octets[id, default: [:]][rang] = p.taille
        if p.taille > 10_000_000 { arrivees[id]?.verifie = true }
        do {
            let e = try await Task.detached { try Self.empreinte(ici) }.value
            guard e == p.sha256 else { throw Refus(phrase: "Le fichier reçu est abîmé, il a été effacé. Relance le téléchargement.") }
            try? FileManager.default.removeItem(atPath: p.chemin)
            try FileManager.default.moveItem(at: ici, to: URL(filePath: p.chemin))
            arrivees[id]?.verifie = false
            guard m.pieces.allSatisfy(Self.present) else { return }
            // Un modèle trouvé sur Hugging Face : le moteur l'ouvre pour de vrai avant qu'on le propose.
            if m.origine == "hf" { _ = try await Coeur.demander("examiner", ["id": id]) }
            pauses[id] = nil
            finir(id, "\(m.nom) est installé.")
        } catch {
            try? FileManager.default.removeItem(at: ici)
            await arreter(id)
            finir(id, error.localizedDescription)
        }
    }

    private func finir(_ id: String, _ phrase: String) {
        arrivees[id] = nil
        Etat.commun.avis = phrase
        Etat.commun.rafraichir()
    }

    nonisolated private static func empreinte(_ u: URL) throws -> String {
        let f = try FileHandle(forReadingFrom: u)
        defer { try? f.close() }
        var h = SHA256()
        while try autoreleasepool(invoking: {
            guard let d = try f.read(upToCount: 1 << 20), !d.isEmpty else { return false }
            h.update(data: d)
            return true
        }) {}
        return h.finalize().map { String(format: "%02x", $0) }.joined()
    }
}

extension Telechargeur: URLSessionDownloadDelegate {
    nonisolated func urlSession(_ s: URLSession, downloadTask t: URLSessionDownloadTask, didWriteData: Int64, totalBytesWritten fait: Int64, totalBytesExpectedToWrite tout: Int64) {
        guard let c = Self.cle(t) else { return }
        Task { @MainActor in
            octets[c.id, default: [:]][c.rang] = fait
            guard let v = arrivees[c.id], let m = Etat.commun.modeles.first(where: { $0.id == c.id }), m.taille > 0 else { return }
            let a = Double(octets[c.id]?.values.reduce(0, +) ?? 0) / Double(m.taille)
            // Une nouvelle par pour mille : redessiner à chaque paquet fatiguerait la batterie.
            if abs(a - v.fait) > 0.001 { arrivees[c.id]?.fait = min(a, 1) }
        }
    }

    nonisolated func urlSession(_ s: URLSession, downloadTask t: URLSessionDownloadTask, didFinishDownloadingTo recu: URL) {
        guard let c = Self.cle(t) else { return }
        // Le système efface ce fichier dès la fin de cette fonction : on le déplace d'abord.
        let ici = Etat.dossier.appending(path: "\(c.id)#\(c.rang).recu")
        try? FileManager.default.removeItem(at: ici)
        let bon = (t.response as? HTTPURLResponse).map { (200..<300).contains($0.statusCode) } ?? false
        let range = bon && (try? FileManager.default.moveItem(at: recu, to: ici)) != nil
        Task { @MainActor in
            if range { return await ranger(c.id, c.rang, ici) }
            await arreter(c.id)
            finir(c.id, "Le téléchargement a échoué. Réessaie plus tard.")
        }
    }

    nonisolated func urlSession(_ s: URLSession, task t: URLSessionTask, didCompleteWithError e: Error?) {
        guard let e = e as NSError?, e.code != NSURLErrorCancelled, let c = Self.cle(t) else { return }
        let d = e.userInfo[NSURLSessionDownloadTaskResumeData] as? Data
        Task { @MainActor in
            if let d { try? d.write(to: Self.reprise(c.id, c.rang)) }
            await arreter(c.id)
            Etat.commun.avis = "Le téléchargement s'est interrompu. Touche Reprendre quand la connexion revient."
        }
    }

    nonisolated func urlSessionDidFinishEvents(forBackgroundURLSession s: URLSession) {
        Task { @MainActor in
            reveil?()
            reveil = nil
        }
    }
}
