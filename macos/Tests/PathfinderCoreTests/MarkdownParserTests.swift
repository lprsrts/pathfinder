import XCTest
@testable import PathfinderCore

final class MarkdownParserTests: XCTestCase {
    func testHeadingsParagraphsAndHorizontalRules() {
        let md = """
        # Main Title

        Intro paragraph with **bold** and `inline`.

        ## Section Two

        ---

        ### Subheading ###
        """
        let blocks = MarkdownParser.parse(md)
        XCTAssertEqual(blocks, [
            .heading(level: 1, text: "Main Title"),
            .paragraph("Intro paragraph with **bold** and `inline`."),
            .heading(level: 2, text: "Section Two"),
            .horizontalRule,
            .heading(level: 3, text: "Subheading"),
        ])
    }

    func testBulletAndOrderedListsWithContinuation() {
        let md = """
        - First bullet
          continued here
        - Second bullet

        1. Step one
        2. Step two
           with extra detail
        """
        let blocks = MarkdownParser.parse(md)
        XCTAssertEqual(blocks, [
            .bulletList([
                "First bullet continued here",
                "Second bullet",
            ]),
            .orderedList([
                "Step one",
                "Step two with extra detail",
            ]),
        ])
    }

    func testBlockquotesForWhereToLookExcerpts() {
        let md = """
        Where to look:

        > **FUB_Folien1.pdf p.19 l.1-13**
        > A linear operator satisfies T(ax + by) = aT(x) + bT(y).
        >
        > - Check homogeneity
        > - Check additivity
        """
        let blocks = MarkdownParser.parse(md)
        XCTAssertEqual(blocks, [
            .paragraph("Where to look:"),
            .blockquote([
                .paragraph("**FUB_Folien1.pdf p.19 l.1-13** A linear operator satisfies T(ax + by) = aT(x) + bT(y)."),
                .bulletList(["Check homogeneity", "Check additivity"]),
            ]),
        ])
    }

    func testFencedCodeBlocksWithLanguageAndUnclosedStreamingFence() {
        let md = """
        Here is an example:

        ```swift
        struct Point {
            let x: Int
            let y: Int
        }
        ```

        Streaming snippet:

        ```python
        def greet():
            return "hi"
        """
        let blocks = MarkdownParser.parse(md)
        XCTAssertEqual(blocks, [
            .paragraph("Here is an example:"),
            .codeBlock(
                language: "swift",
                code: """
                struct Point {
                    let x: Int
                    let y: Int
                }
                """
            ),
            .paragraph("Streaming snippet:"),
            .codeBlock(
                language: "python",
                code: """
                def greet():
                    return "hi"
                """
            ),
        ])
    }

    func testParseReplyExtractsTrailingNextCallout() {
        let md = """
        That matches the definition on slide 19.

        > FUB_Folien1.pdf p.19 l.22

        Next: Explain why superposition fails for nonlinear operators.
        """
        let parsed = MarkdownParser.parseReply(md)
        XCTAssertEqual(parsed.blocks, [
            .paragraph("That matches the definition on slide 19."),
            .blockquote([.paragraph("FUB_Folien1.pdf p.19 l.22")]),
        ])
        XCTAssertEqual(parsed.nextCallout, "Explain why superposition fails for nonlinear operators.")
    }

    func testParseReplyExtractsBoldNextAndInlineTrailingNext() {
        let mdBold = """
        Summary complete.

        **Next:** Run `/check` when ready.
        """
        let parsedBold = MarkdownParser.parseReply(mdBold)
        XCTAssertEqual(parsedBold.blocks, [.paragraph("Summary complete.")])
        XCTAssertEqual(parsedBold.nextCallout, "Run `/check` when ready.")

        let mdSamePara = """
        Good progress on part 1.
        Next: Move to eigenvalues.
        """
        let parsedSame = MarkdownParser.parseReply(mdSamePara)
        XCTAssertEqual(parsedSame.blocks, [.paragraph("Good progress on part 1.")])
        XCTAssertEqual(parsedSame.nextCallout, "Move to eigenvalues.")
    }

    func testParseReplyDoesNotExtractNextInsideCodeBlock() {
        let md = """
        ```
        Next: this is code
        ```
        """
        let parsed = MarkdownParser.parseReply(md)
        XCTAssertNil(parsed.nextCallout)
        XCTAssertEqual(parsed.blocks, [.codeBlock(language: nil, code: "Next: this is code")])
    }

    func testDisplayAndInlineLatexMathParsing() {
        let md = """
        The stochastic voltage source $v_n(t)$ drives the circuit:

        $$
        LC\\frac{d^2 u_c}{dt^2} + RC\\frac{du_c}{dt} + u_c = v_n(t)
        $$

        And with bracket syntax:

        \\[E = \\hbar \\omega\\]
        """
        let blocks = MarkdownParser.parse(md)
        XCTAssertEqual(blocks, [
            .paragraph("The stochastic voltage source $v_n(t)$ drives the circuit:"),
            .mathBlock("LC\\frac{d^2 u_c}{dt^2} + RC\\frac{du_c}{dt} + u_c = v_n(t)"),
            .paragraph("And with bracket syntax:"),
            .mathBlock("E = \\hbar \\omega"),
        ])

        let nodes = LatexMath.parseNodes("LC\\frac{d^2 u_c}{dt^2} + u_c = v_n(t)")
        XCTAssertTrue(nodes.contains { if case .fraction = $0 { return true }; return false })

        let runs = LatexMath.inlineRuns("v_n(t)")
        XCTAssertTrue(runs.contains { $0.role == .sub && $0.text == "n" })
    }
}
