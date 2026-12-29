import SwiftUI

private func nombre(_ x: Double, _ chiffres: Int) -> String {
    x.formatted(.number.precision(.fractionLength(0...chiffres)).locale(Locale(identifier: "fr_FR")))
}

/// Fichiers et stockage, comptés comme iOS les affiche.
func taille(_ n: Int64) -> String {
    n >= 1_000_000_000 ? "\(nombre(Double(n) / 1e9, n >= 100_000_000_000 ? 0 : 1)) Go" : "\(nombre(Double(n) / 1e6, 0)) Mo"
}
func memoire(_ n: Int64) -> String { "\(nombre(Double(n) / 1_073_741_824, 1)) Go" }
func vitesse(_ v: Double) -> String { "\(nombre(v, 1)) tokens/s" }
func pourcent(_ v: Double) -> String { "\(Int(v * 100)) %" }

/// « 1,3 M », « 45 k » : un ordre de grandeur suffit pour une popularité.
func compte(_ n: Int64) -> String {
    n >= 1_000_000 ? "\(nombre(Double(n) / 1e6, 1)) M" : n >= 1000 ? "\(nombre(Double(n) / 1e3, 0)) k" : "\(n)"
}
func duree(_ s: Double) -> String { s < 60 ? "\(nombre(s, 0)) s" : "\(Int(s) / 60) min \(String(format: "%02d", Int(s) % 60)) s" }

struct Jauge: View {
    let part: Double
    var couleur = Color.accentColor

    var body: some View {
        GeometryReader { g in
            Capsule().fill(.quaternary).overlay(alignment: .leading) { Capsule().fill(couleur).frame(width: g.size.width * min(max(part, 0), 1)) }
        }
        .frame(height: 8)
        .accessibilityHidden(true)
    }
}
