package io.github.zerodice0.beardr

import io.github.zerodice0.beardr.connection.OutputMatch
import io.github.zerodice0.beardr.connection.OutputSearchResult
import io.github.zerodice0.beardr.ui.outputDistanceLabel
import io.github.zerodice0.beardr.ui.outputQueryProblem
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class OutputSearchTest {
    private fun result(total: Int, shown: Int, complete: Boolean) = OutputSearchResult(
        List(shown) { OutputMatch("line $it", it.toLong(), it * 2L) }, total, 1000, complete, 1000)

    @Test fun queryProblemsMatchTheGatewayLimits() {
        assertNotNull(outputQueryProblem("   "))
        assertNotNull(outputQueryProblem("a".repeat(201)))
        assertNotNull(outputQueryProblem("a\u0007b"))
        assertNull(outputQueryProblem("a".repeat(200)))
        assertNull(outputQueryProblem("  한글 검색  "))
    }

    @Test fun summaryTellsWhenOlderOutputWasNotSearched() {
        assertEquals("일치하는 줄이 없습니다.", result(0, 0, true).summary())
        assertTrue(result(0, 0, false).summary().contains("더 오래된 출력은 검색하지 못했습니다"))
        assertEquals("3건 찾았습니다.", result(3, 3, true).summary())
        assertTrue(result(250, 100, true).summary().startsWith("250건 중 100건"))
        assertTrue(result(2, 2, false).summary().contains("최근 1000줄"))
    }

    @Test fun distanceIsMeasuredFromTheBottom() {
        assertEquals("맨 아래 줄", outputDistanceLabel(OutputMatch("x", 0, 0)))
        assertEquals("맨 아래에서 12줄 위", outputDistanceLabel(OutputMatch("x", 12, 7)))
    }

    @Test fun parseRejectsNegativeDistancesAndInconsistentTotals() {
        fun body(from: Long, total: Int) = JSONObject("""{"total":$total,"searchedRows":5,"complete":true,"maxRows":1000,
            "matches":[{"text":"x","fromBottom":$from,"offsetFromBottom":0}]}""")
        assertEquals(1, OutputSearchResult.parse(body(3, 1)).matches.size)
        for (bad in listOf(body(-1, 1), body(3, 0))) {
            assertTrue(runCatching { OutputSearchResult.parse(bad) }.isFailure)
        }
    }
}
