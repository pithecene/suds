// The tones and the small parts that each view of the window shares.
//
// The tones are the Slint window's (`apps/desktop/ui/controls.slint`), so a class, a
// checkout, and a level take one color on each system. Text takes the system's own styles.

import SwiftUI

extension Color {
    /// A tint that the window's model writes as `0xRRGGBB`.
    init(tint: UInt32) {
        self.init(
            .sRGB,
            red: Double((tint >> 16) & 0xff) / 255,
            green: Double((tint >> 8) & 0xff) / 255,
            blue: Double(tint & 0xff) / 255
        )
    }
}

enum Tones {
    static let normal = Color(tint: 0x2f9e6b)
    static let soft = Color(tint: 0xd98a00)
    static let hard = Color(tint: 0xd6453d)
    static let main = Color(tint: 0x4c7fe0)
    static let linked = Color(tint: 0x8a72f0)
    static let build = Color(tint: 0xe0951c)
    static let track = Color.primary.opacity(0.12)
    /// The outline of the map's rectangle beneath the pointer, fainter than a selection's.
    static let outline = Color.primary.opacity(0.55)

    /// The tint of a pressure level, by the rank that the model gives it.
    static func level(_ rank: Int32) -> Color {
        switch rank {
        case 2: hard
        case 1: soft
        default: normal
        }
    }

    /// The tint of a run's outcome, by the rank that the model gives it.
    static func outcome(_ rank: Int32) -> Color {
        switch rank {
        case 3: .secondary
        case 2: hard
        case 1: soft
        default: normal
        }
    }
}

/// A card of the window: a rounded surface with a hairline around it.
struct Card<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        content
            .background(Color(nsColor: .controlBackgroundColor))
            .clipShape(RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(.separator))
    }
}

/// A card's heading in small capitals.
struct Heading: View {
    let text: String

    init(_ text: String) {
        self.text = text
    }

    var body: some View {
        Text(text)
            .font(.caption.weight(.semibold))
            .tracking(0.6)
            .foregroundStyle(.secondary)
    }
}

/// A line of small muted text, which ends in an ellipsis when it has no room.
struct Caption: View {
    let text: String

    init(_ text: String) {
        self.text = text
    }

    var body: some View {
        Text(text)
            .font(.caption)
            .foregroundStyle(.secondary)
            .lineLimit(1)
            .truncationMode(.tail)
    }
}

/// A horizontal bar that fills a share of its track. A screen reader reads the text beside
/// it, so the bar itself states nothing.
struct Meter: View {
    let share: Float
    var fill: Color = .accentColor
    var height: CGFloat = 6

    var body: some View {
        GeometryReader { geometry in
            ZStack(alignment: .leading) {
                Capsule().fill(Tones.track)
                Capsule()
                    .fill(fill)
                    .frame(width: geometry.size.width * CGFloat(max(0, min(1, share))))
            }
        }
        .frame(height: height)
        .accessibilityHidden(true)
    }
}

/// A bar that fills a share of its track, with the build state's part of the fill in its
/// own tint.
struct Split: View {
    let share: Float
    let buildShare: Float
    let fill: Color

    var body: some View {
        GeometryReader { geometry in
            let filled = geometry.size.width * CGFloat(max(0, min(1, share)))
            let build = filled * CGFloat(max(0, min(1, buildShare)))
            ZStack(alignment: .leading) {
                Tones.track
                fill.frame(width: filled)
                Tones.build.frame(width: build).offset(x: filled - build)
            }
        }
        .frame(height: 6)
        .clipShape(Capsule())
        .accessibilityHidden(true)
    }
}

/// A word or two on a faint ground of its own tint.
struct Pill: View {
    let text: String
    let tint: Color

    var body: some View {
        Text(text)
            .font(.caption.weight(.semibold))
            .foregroundStyle(tint)
            .padding(.horizontal, 8)
            .frame(height: 18)
            .background(tint.opacity(0.16), in: Capsule())
    }
}

/// One entry of the map's legend.
struct LegendKey: View {
    let tint: Color
    let text: String

    var body: some View {
        HStack(spacing: 5) {
            RoundedRectangle(cornerRadius: 2).fill(tint).frame(width: 8, height: 8)
            Caption(text)
        }
    }
}

/// A ring that turns while work runs, with the words that state the work.
struct Busy: View {
    let text: String

    var body: some View {
        HStack(spacing: 8) {
            ProgressView().controlSize(.small)
            Text(text)
        }
    }
}

/// One row's ground in a list: the system's selection color for the selected row. The selected
/// row also raises its background's prominence, so its secondary text stays legible here.
struct RowGround: View {
    let selected: Bool

    var body: some View {
        if selected {
            Color(nsColor: .selectedContentBackgroundColor)
        } else {
            Color.clear
        }
    }
}
