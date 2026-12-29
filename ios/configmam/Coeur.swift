import Foundation

/// Une demande refusée par le cœur, avec une phrase à montrer telle quelle.
struct Refus: LocalizedError {
    let phrase: String
    var errorDescription: String? { phrase }
}

typealias Objet = [String: Any]

enum Coeur {
    /// Peut attendre un disque : jamais depuis le fil de l'écran.
    static func demande(_ action: String, _ avec: Objet = [:]) throws -> Any? {
        let d = avec.merging(["action": action]) { _, action in action }
        let texte = String(decoding: try JSONSerialization.data(withJSONObject: d), as: UTF8.self)
        guard let p = configmam_appel(texte) else { throw Refus(phrase: "Le cœur ne répond pas.") }
        defer { configmam_rendre(p) }
        let r = try JSONSerialization.jsonObject(with: Data(String(cString: p).utf8)) as? Objet ?? [:]
        if let e = r["erreur"] as? String { throw Refus(phrase: e) }
        return r["ok"]
    }

    /// La même, hors du fil de l'écran, dans l'ordre des demandes.
    static func demander(_ action: String, _ avec: Objet = [:]) async throws -> Any? {
        try await withCheckedThrowingContinuation { suite in
            file.async { suite.resume(with: Result { try demande(action, avec) }) }
        }
    }

    private static let file = DispatchQueue(label: "coeur", qos: .userInitiated)
}
