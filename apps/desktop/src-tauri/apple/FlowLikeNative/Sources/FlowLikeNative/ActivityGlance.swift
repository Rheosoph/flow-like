import Foundation

/// Which bot turns earn a new Live Activity. The hub lists a turn as queued or waiting for as long
/// as it is parked, up to a week: an approval nobody answered, a question no host picked up. A
/// card started for one of those is born stale and comes back on every app launch.
public enum NativeBotActivityPolicy {
    public static let staleAfter: TimeInterval = 300
    public static let activeStatuses: Set<String> = ["queued", "running", "waiting"]

    /// A running turn is held by a host's lease, so it is work whatever its age. Queued and
    /// waiting turns are work in progress only while they are recent.
    public static func startsCard(status: String?, updatedAt: Date?, now: Date = Date()) -> Bool {
        guard let status, activeStatuses.contains(status) else { return false }
        guard status != "running", let updatedAt else { return true }
        return now.timeIntervalSince(updatedAt) < staleAfter
    }
}

/// The words a Live Activity shows. The lock screen card has room for a sentence; CarPlay and the
/// watch Smart Stack draw the small card, which is read in a glance and cannot be tapped.
public struct NativeActivityGlance: Equatable, Sendable {
    public enum Kind: Sendable { case run, bot }

    public static let staleStatus = "Open Flow Like for current status"

    public let kind: Kind
    public let title: String
    /// The lock screen line.
    public let status: String
    /// The same state in the few words the small card has room for.
    public let shortStatus: String
    /// Nil while the last update is too old to trust, so a stale bar never looks like progress.
    public let progress: Double?
    /// The bot stopped until its owner answers.
    public let needsAttention: Bool
    public let symbol: String

    public init(kind: Kind, title: String, status: String, progress: Double?, isStale: Bool) {
        let state = status.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let waiting = kind == .bot && state == "waiting"
        let label = state.isEmpty ? "Running" : state.capitalized
        self.kind = kind
        self.title = title
        self.needsAttention = waiting && !isStale
        self.progress = isStale ? nil : progress.flatMap { $0.isFinite ? min(1, max(0, $0)) : nil }
        if isStale {
            self.status = Self.staleStatus
            self.shortStatus = "No recent update"
            self.symbol = "clock"
        } else if waiting {
            self.status = "Waiting for your response"
            self.shortStatus = "Reply needed"
            self.symbol = "hand.raised"
        } else {
            self.status = label
            self.shortStatus = label
            self.symbol = kind == .bot ? "ellipsis" : "arrow.trianglehead.2.clockwise.rotate.90"
        }
    }

    /// One sentence for VoiceOver and the car's spoken summaries.
    public var spoken: String {
        let percent = progress.map { ", \(Int(($0 * 100).rounded())) percent" } ?? ""
        return "\(title), \(shortStatus)\(percent)"
    }
}
