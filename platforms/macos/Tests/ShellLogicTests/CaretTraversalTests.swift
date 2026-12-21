import XCTest
@testable import ShellLogic

final class CaretTraversalTests: XCTestCase {
    func testPreservesOrderAndSiblingGaps() throws {
        let tree = [0: [1, 2, 3, 4], 2: [5, 6]]
        let leaves = try XCTUnwrap(boundedCaretLeaves(0, budget: .init(hasTime: { true }),
            children: { tree[$0] ?? [] }, isLeaf: { [1, 4, 5, 6].contains($0) }))
        XCTAssertEqual(leaves.map { $0.node }, [1, 5, 6, 4])
        XCTAssertEqual(leaves.map { $0.index }, [0, 0, 1, 3])
        XCTAssertEqual(leaves[0].parent, leaves[3].parent)
        XCTAssertEqual(leaves[1].parent, leaves[2].parent)
        XCTAssertNotEqual(leaves[0].parent, leaves[1].parent)
    }

    func testAbandonsWideTraversalEvenIfItHasNoLeaves() {
        var classified = 0
        let budget = CaretTraversalBudget(maxNodes: 4, hasTime: { true })
        XCTAssertNil(boundedCaretLeaves(0, budget: budget,
            children: { $0 == 0 ? Array(1...20) : [] },
            isLeaf: { _ in classified += 1; return false }))
        XCTAssertEqual(classified, 3)
    }

    func testAbandonsDeepTraversalWithoutReturningPartialLeaves() {
        let budget = CaretTraversalBudget(maxDepth: 3, hasTime: { true })
        var deepest = 0
        XCTAssertNil(boundedCaretLeaves(0, budget: budget, children: {
            deepest = max(deepest, $0)
            return $0 == 0 ? [-1, 1] : [$0 + 1]
        }, isLeaf: { $0 < 0 }))
        XCTAssertEqual(deepest, 3)
    }

    func testAbandonsTraversalWhenAnAXReadUsesRemainingTime() {
        var hasTime = true
        var childrenReads = 0
        let budget = CaretTraversalBudget(hasTime: { hasTime })
        XCTAssertNil(boundedCaretLeaves(0, budget: budget, children: { _ in
            childrenReads += 1
            return [1, 2, 3]
        }, isLeaf: { _ in hasTime = false; return false }))
        XCTAssertEqual(childrenReads, 1)
    }
}
