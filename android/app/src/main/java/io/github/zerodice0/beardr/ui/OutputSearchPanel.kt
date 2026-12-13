package io.github.zerodice0.beardr.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import io.github.zerodice0.beardr.connection.GatewayFailure
import io.github.zerodice0.beardr.connection.OutputMatch
import io.github.zerodice0.beardr.connection.OutputSearchResult
import kotlinx.coroutines.CancellationException

/** Reads a pane's recent output on the gateway. It never scrolls the pane or takes the input right. */
internal fun interface OutputSearch {
    suspend fun run(query: String): OutputSearchResult
}

/** The query that was sent, or null when it must not be sent. Matches the gateway's limits. */
internal fun outputQueryProblem(query: String): String? {
    val trimmed = query.trim()
    return when {
        trimmed.isEmpty() -> "검색어를 입력하세요."
        trimmed.length > 200 -> "검색어는 200자 이하로 입력하세요."
        trimmed.any { it.isISOControl() } -> "검색어에 제어 문자를 넣을 수 없습니다."
        else -> null
    }
}

internal fun outputDistanceLabel(match: OutputMatch) =
    if (match.fromBottom == 0L) "맨 아래 줄" else "맨 아래에서 ${match.fromBottom}줄 위"

internal const val VIEW_ONLY_NOTE = "입력권이 없어 화면을 움직일 수 없습니다. 결과만 볼 수 있습니다."

private sealed interface SearchState {
    data object Idle : SearchState
    data object Loading : SearchState
    data class Done(val result: OutputSearchResult) : SearchState
    data class Failed(val message: String) : SearchState
}

/** Search results over the terminal. Only a writer can jump; an observer still reads the results. */
@Composable
internal fun OutputSearchPanel(search: OutputSearch, canJump: Boolean, jump: (Long) -> Unit, close: () -> Unit,
    modifier: Modifier = Modifier) {
    var query by remember { mutableStateOf("") }
    var problem by remember { mutableStateOf<String?>(null) }
    var state by remember { mutableStateOf<SearchState>(SearchState.Idle) }
    var request by remember { mutableIntStateOf(0) }
    var sent by remember { mutableStateOf("") }
    LaunchedEffect(request) {
        if (request == 0) return@LaunchedEffect
        state = SearchState.Loading
        state = try {
            SearchState.Done(search.run(sent))
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: GatewayFailure) {
            SearchState.Failed(failure.guidance)
        } catch (_: Exception) {
            SearchState.Failed("검색하지 못했습니다. 연결 상태를 확인하고 다시 시도하세요.")
        }
    }
    fun submit() {
        problem = outputQueryProblem(query)
        if (problem == null) {
            sent = query.trim()
            request++
        }
    }
    Column(modifier.fillMaxSize().background(Ink.screen).pointerInput(Unit) {
        // The terminal underneath must not receive touches while results are shown.
        awaitPointerEventScope { while (true) awaitPointerEvent().changes.forEach { it.consume() } }
    }) {
        Row(Modifier.fillMaxWidth().background(Ink.bezel).padding(horizontal = 8.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Field("", query, { query = it; problem = null }, Modifier.weight(1f), error = problem != null,
                placeholder = "출력 검색", keyboard = KeyboardOptions(imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(onSearch = { submit() }))
            Action("검색", primary = true, enabled = state != SearchState.Loading, onClick = ::submit)
            Action("닫기", outline = true, onClick = close)
        }
        Seam()
        val status = problem ?: when (val current = state) {
            SearchState.Idle -> null
            SearchState.Loading -> "검색 중입니다."
            is SearchState.Failed -> current.message
            is SearchState.Done -> current.result.summary() +
                if (current.result.matches.isNotEmpty() && !canJump) " $VIEW_ONLY_NOTE" else ""
        }
        if (status != null) {
            Copy(status, Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp)
                .semantics { liveRegion = LiveRegionMode.Polite },
                color = if (problem != null || state is SearchState.Failed) Ink.amber else Ink.dim, size = 12)
        }
        val done = state as? SearchState.Done
        if (done != null) LazyColumn(Modifier.fillMaxWidth().heightIn(min = 0.dp)) {
            itemsIndexed(done.result.matches) { _, match ->
                Tap(Modifier.fillMaxWidth(), enabled = canJump, label = "${outputDistanceLabel(match)}: ${match.text}",
                    takeFocus = false, onClick = { jump(match.offsetFromBottom); close() }) {
                    Column(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp)) {
                        Copy(outputDistanceLabel(match), color = Ink.faint, size = 11)
                        Copy(match.text, mono = true, size = 13, color = if (canJump) Ink.glyph else Ink.dim, lines = 2)
                    }
                }
                Seam()
            }
        }
    }
}
