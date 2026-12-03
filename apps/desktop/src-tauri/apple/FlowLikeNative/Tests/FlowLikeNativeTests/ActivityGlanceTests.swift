import Foundation
import Testing
@testable import FlowLikeNative

@Suite struct ActivityGlanceTests {
    private func run(_ status: String, progress: Double? = nil, stale: Bool = false) -> NativeActivityGlance {
        NativeActivityGlance(kind: .run, title: "Nightly import", status: status, progress: progress, isStale: stale)
    }

    private func bot(_ status: String, progress: Double? = nil, stale: Bool = false) -> NativeActivityGlance {
        NativeActivityGlance(kind: .bot, title: "Atlas", status: status, progress: progress, isStale: stale)
    }

    @Test func runStatesReadTheSameOnTheLockScreenAndInTheCar() {
        for (status, label) in [("running", "Running"), ("queued", "Queued"), ("pending", "Pending"), ("RUNNING", "Running")] {
            let glance = run(status)
            #expect(glance.status == label)
            #expect(glance.shortStatus == label)
            #expect(!glance.needsAttention)
            #expect(glance.symbol == "arrow.trianglehead.2.clockwise.rotate.90")
        }
    }

    @Test func waitingBotAsksForItsOwnerInFewerWordsOnTheSmallCard() {
        let glance = bot("waiting")
        #expect(glance.status == "Waiting for your response")
        #expect(glance.shortStatus == "Reply needed")
        #expect(glance.needsAttention)
        #expect(glance.symbol == "hand.raised")
        #expect(glance.shortStatus.count < glance.status.count)
    }

    @Test func waitingMeansAttentionOnlyForABot() {
        let glance = run("waiting")
        #expect(!glance.needsAttention)
        #expect(glance.status == "Waiting")
        #expect(bot("running").symbol == "ellipsis")
        #expect(!bot("running").needsAttention)
    }

    @Test func staleActivityNeverShowsOldProgressOrAsksForAttention() {
        for glance in [run("running", progress: 0.8, stale: true), bot("waiting", progress: 0.8, stale: true)] {
            #expect(glance.status == NativeActivityGlance.staleStatus)
            #expect(glance.shortStatus == "No recent update")
            #expect(glance.progress == nil)
            #expect(!glance.needsAttention)
            #expect(glance.symbol == "clock")
        }
    }

    @Test func progressStaysInsideTheBarAndDropsValuesThatAreNotNumbers() {
        #expect(run("running", progress: 0.4).progress == 0.4)
        #expect(run("running", progress: -3).progress == 0)
        #expect(run("running", progress: 7).progress == 1)
        #expect(run("running", progress: .nan).progress == nil)
        #expect(run("running", progress: .infinity).progress == nil)
        #expect(run("running").progress == nil)
    }

    @Test func missingStatusStillNamesTheWork() {
        for status in ["", "   ", "\n"] {
            #expect(run(status).status == "Running")
            #expect(bot(status).shortStatus == "Running")
        }
        #expect(bot(" Waiting \n").needsAttention)
    }

    @Test func spokenSummaryNamesTheWorkItsStateAndProgress() {
        #expect(run("running", progress: 0.456).spoken == "Nightly import, Running, 46 percent")
        #expect(bot("waiting").spoken == "Atlas, Reply needed")
        #expect(run("running", progress: 0.9, stale: true).spoken == "Nightly import, No recent update")
    }

    /// A 176 pt tile fits 16 characters beside the glyph; "Needs your response" (19) was cut off there.
    @Test func smallCardWordsFitOneLine() {
        let glances = [run("running"), run("queued"), run("pending"), bot("waiting"), bot("running"), bot("queued"),
                       run("running", stale: true), bot("waiting", stale: true)]
        for glance in glances { #expect(glance.shortStatus.count <= 16) }
    }
}

@Suite struct BotActivityPolicyTests {
    private let now = Date(timeIntervalSince1970: 1_800_000_000)
    private func starts(_ status: String?, age: TimeInterval?) -> Bool {
        NativeBotActivityPolicy.startsCard(status: status, updatedAt: age.map { now.addingTimeInterval(-$0) }, now: now)
    }

    @Test func recentWorkGetsACard() {
        for status in ["queued", "running", "waiting"] { #expect(starts(status, age: 20)) }
    }

    @Test func approvalNobodyAnsweredDoesNotComeBackOnEveryLaunch() {
        #expect(!starts("waiting", age: 2 * 86_400))
        #expect(!starts("waiting", age: NativeBotActivityPolicy.staleAfter))
        #expect(starts("waiting", age: NativeBotActivityPolicy.staleAfter - 1))
    }

    @Test func questionNoHostPickedUpIsNotWorkInProgress() {
        #expect(!starts("queued", age: 3_600))
        #expect(!starts("queued", age: 6 * 86_400))
    }

    @Test func runningTurnIsWorkWhateverItsAge() {
        #expect(starts("running", age: 45 * 60))
        #expect(starts("running", age: nil))
    }

    @Test func turnWithoutATimestampKeepsItsCard() {
        #expect(starts("queued", age: nil))
        #expect(starts("waiting", age: nil))
    }

    @Test func finishedAndUnknownStatesNeverStartACard() {
        for status in ["done", "failed", "cancelled", "expired", "scheduled", "paused", "", "RUNNING"] {
            #expect(!starts(status, age: 1))
        }
        #expect(!starts(nil, age: 1))
    }

    @Test func aClockAheadOfTheHubDoesNotHideFreshWork() {
        #expect(starts("queued", age: -30))
    }

    /// A card started inside the window is not already stale when it appears.
    @Test func startWindowMatchesTheStaleDate() {
        #expect(NativeBotActivityPolicy.staleAfter == 300)
    }
}
