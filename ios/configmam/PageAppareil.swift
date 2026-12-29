import SwiftUI

private struct Mesures {
    var libre: Int64 = 0
    var memoire: Int64 = 0
    var stockage: Int64 = 1
    var place: Int64 = 0
    var charge = 0.0
    var branche = false
    var chaleur = ""

    @MainActor static func lire() async -> Mesures {
        let e = try? await Coeur.demander("etat") as? Objet
        var m = Mesures()
        m.libre = (e?["memoire_libre"] as? NSNumber)?.int64Value ?? 0
        m.memoire = (e?["memoire_totale"] as? NSNumber)?.int64Value ?? 0
        m.place = Etat.libre
        m.stockage = Int64((try? URL.homeDirectory.resourceValues(forKeys: [.volumeTotalCapacityKey]))?.volumeTotalCapacity ?? 1)
        UIDevice.current.isBatteryMonitoringEnabled = true
        m.charge = Double(max(UIDevice.current.batteryLevel, 0))
        m.branche = [.charging, .full].contains(UIDevice.current.batteryState)
        m.chaleur = switch ProcessInfo.processInfo.thermalState {
        case .nominal: "Normale"
        case .fair: "Un peu élevée"
        case .serious: "Élevée : iOS ralentit les calculs"
        case .critical: "Très élevée : laisse l'iPhone refroidir"
        @unknown default: "Inconnue"
        }
        return m
    }
}

struct PageAppareil: View {
    @State private var m = Mesures()

    /// Le nom technique, par exemple « iPhone17,1 » : iOS ne donne pas le nom commercial.
    private let type: String = {
        var u = utsname()
        uname(&u)
        return withUnsafeBytes(of: &u.machine) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
    }()

    var body: some View {
        NavigationStack {
            List {
                Section {
                    LabeledContent("Mémoire de l'iPhone", value: memoire(m.memoire))
                    LabeledContent("Accordée à configmam", value: memoire(m.libre))
                } header: { Text("Mémoire") } footer: {
                    Text("iOS partage la mémoire entre les applications. La seconde valeur est ce qu'un modèle peut utiliser maintenant.")
                }
                Section("Stockage") {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("\(taille(m.place)) libres sur \(taille(m.stockage))")
                        Jauge(part: 1 - Double(m.place) / Double(m.stockage))
                    }
                }
                Section("Batterie") {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(pourcent(m.charge) + (m.branche ? ", en charge" : ""))
                        Jauge(part: m.charge)
                    }
                    LabeledContent("Chaleur", value: m.chaleur)
                }
                Section("Système") {
                    LabeledContent("Modèle", value: type)
                    LabeledContent("Cœurs", value: "\(ProcessInfo.processInfo.processorCount)")
                    LabeledContent(UIDevice.current.systemName, value: UIDevice.current.systemVersion)
                }
            }
            .navigationTitle("Appareil")
        }
        .task {
            while !Task.isCancelled {
                m = await .lire()
                try? await Task.sleep(for: .seconds(2))
            }
        }
    }
}
