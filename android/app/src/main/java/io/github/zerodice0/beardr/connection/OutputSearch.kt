package io.github.zerodice0.beardr.connection

import org.json.JSONObject

/** One matching row of the pane's recent output. */
internal data class OutputMatch(val text: String, val fromBottom: Long, val offsetFromBottom: Long)

/** Newest match first. `complete` is false when herdr cut off older output before the search. */
internal data class OutputSearchResult(val matches: List<OutputMatch>, val total: Int, val searchedRows: Int,
    val complete: Boolean, val maxRows: Int) {
    companion object {
        fun parse(body: JSONObject): OutputSearchResult {
            val entries = body.getJSONArray("matches")
            val matches = List(entries.length()) { index ->
                val entry = entries.getJSONObject(index)
                OutputMatch(entry.getString("text"), entry.getLong("fromBottom").also { require(it >= 0) },
                    entry.getLong("offsetFromBottom").also { require(it >= 0) })
            }
            val total = body.getInt("total")
            require(total >= matches.size)
            return OutputSearchResult(matches, total, body.getInt("searchedRows"), body.getBoolean("complete"),
                body.getInt("maxRows"))
        }
    }

    /** Short summary for the result header. */
    fun summary(): String {
        val range = "최근 ${searchedRows}줄"
        val count = if (total > matches.size) "${total}건 중 ${matches.size}건" else "${total}건"
        return when {
            total == 0 -> if (complete) "일치하는 줄이 없습니다." else "${range}에서 일치하는 줄이 없습니다. 더 오래된 출력은 검색하지 못했습니다."
            complete -> "$count 찾았습니다."
            else -> "${range}에서 $count 찾았습니다. 더 오래된 출력은 검색하지 못했습니다."
        }
    }
}
