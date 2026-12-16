package io.github.zerodice0.beardr.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertWidthIsAtLeast
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import io.github.zerodice0.beardr.connection.HostIdentity
import io.github.zerodice0.beardr.connection.Pairing
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.PaneCatalog
import io.github.zerodice0.beardr.overview.OverviewView
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class EntryTest {
    @get:Rule val ui = createComposeRule()

    @Test fun externalPairingRequiresAddressConfirmation() {
        var confirmed = false
        val input = requireNotNull(Pairing.manual("https://example.org", "012345", external = true))
        ui.setContent { BeardrTheme { ConfirmPair(input, { confirmed = true }, {}) } }
        ui.onNodeWithText("확인하고 연결").assertIsNotEnabled()
        ui.onNodeWithText("Phone setup의 주소와 일치합니다").performClick()
        ui.onNodeWithText("확인하고 연결").assertIsEnabled().performClick()
        ui.runOnIdle { assertEquals(true, confirmed) }
    }

    @Test fun cancelPairingConfirmationDoesNotSubmit() {
        var submitted = false
        var canceled = false
        val input = requireNotNull(Pairing.manual("https://example.org", "012345"))
        ui.setContent { BeardrTheme { ConfirmPair(input, { submitted = true }, { canceled = true }) } }
        ui.onNodeWithText("취소").performScrollTo().performClick()
        ui.runOnIdle { assertEquals(true, canceled); assertEquals(false, submitted) }
    }

    @Test fun keyEditorShowsGroupedSpecialKeysAndRejectsClear() {
        ui.setContent {
            BeardrTheme {
                val context = LocalContext.current
                EditKeys(remember(context) { KeyPreferences(context) }, KeyProfile.SHELL) {}
            }
        }
        ui.onNodeWithContentDescription("특수키").performClick()
        ui.onNodeWithText("기본 및 편집").assertExists()
        ui.onNodeWithText("이동").assertExists()
        ui.onNodeWithText("기능 키").assertExists()
        ui.onNodeWithText("Clear (전송 불가)").performScrollTo().performClick()
        ui.onNodeWithText("키 추가").performScrollTo().performClick()
        ui.onNodeWithText("보낼 수 없음").assertExists()
    }

    @Test fun firstHostAddShowsPrivacyPolicyOnlyWhenConfigured() = assertHostAddPrivacyPolicy(first = true)

    @Test fun hostAddPageShowsPrivacyPolicyOnlyWhenConfigured() = assertHostAddPrivacyPolicy(first = false)

    private fun assertHostAddPrivacyPolicy(first: Boolean) {
        val showPolicy = mutableStateOf(false)
        var opened = 0
        ui.setContent {
            BeardrTheme {
                HostAdd(first, null, {}, {}, {}, {}, {}, privacyPolicy = if (showPolicy.value) ({ opened++ }) else null) {}
            }
        }
        val link = ui.onNodeWithText("개인정보처리방침")
        link.assertDoesNotExist()
        ui.runOnIdle { showPolicy.value = true }
        link.performScrollTo().assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp).performClick()
        ui.runOnIdle { assertEquals(1, opened) }
        ui.runOnIdle { showPolicy.value = false }
        link.assertDoesNotExist()
    }

    @Test fun settingsKeepsChosenProfileAndEditorDuringPaneRefresh() {
        val original = Pane("local", "t1", "Active", "p1", agent = "pi", agentStatus = "working")
        val pane = mutableStateOf<Pane?>(original)
        ui.setContent {
            BeardrTheme {
                val context = LocalContext.current
                SettingsScreen(remember(context) { KeyPreferences(context) }, pane.value, false, CrashConsent.OFF,
                    {}, {}, {}, {}, {}, false, "", {}, PiBindings(), "", null, false,
                    false, emptyMap(), emptyList(), false, { _, _ -> }, privacyPolicy = null)
            }
        }
        val profile = ui.onNodeWithContentDescription("프로필")
        profile.performClick()
        ui.onNodeWithText(KeyProfile.CODEX.title).performClick()
        ui.runOnIdle {
            pane.value = PaneCatalog(listOf(original.copy(agentStatus = "done", summary = "Finished")))
                .updateSelection(pane.value)
        }
        ui.onNodeWithText(KeyProfile.CODEX.title).assertExists()
        ui.onNodeWithText("키 바 편집").performClick()
        val title = ui.onNodeWithText("${KeyProfile.CODEX.title} 키 바 편집")
        title.assertExists()
        ui.runOnIdle {
            pane.value = PaneCatalog(listOf(original.copy(agentStatus = "idle", agent = "claude")))
                .updateSelection(pane.value)
        }
        title.assertExists()
    }

    @Test fun panelKeepsBrandForOneHostAndExpandsForTwoHosts() {
        val current = requireNotNull(HostIdentity.parse("https://xn--bj0bj06e.example.test"))
        val other = requireNotNull(HostIdentity.parse("https://xn--bcher-kva.example.test"))
        val hosts = mutableStateOf(listOf(current))
        val selected = mutableListOf<HostIdentity>()
        var settingsOpened = 0
        ui.setContent {
            BeardrTheme {
                Panel(280.dp, null, emptyList(), emptyList(), {}, {}, {},
                    hostPicker = HostPicker.forHosts(hosts.value, current) { selected.add(it) },
                    manageHosts = { settingsOpened++ })
            }
        }
        ui.onNodeWithText("beardr").assertIsDisplayed()
        val header = ui.onNodeWithContentDescription("호스트 선택: https://한글.example.test")
        header.assertDoesNotExist()
        ui.runOnIdle { hosts.value = listOf(current, other) }
        val target = ui.onNodeWithText("https://bücher.example.test")
        val manage = ui.onNodeWithText("설정에서 호스트 관리")
        target.assertDoesNotExist()
        manage.assertDoesNotExist()
        header.assertIsDisplayed().performClick()
        manage.performScrollTo().assertIsDisplayed().performClick()
        manage.assertDoesNotExist()
        ui.runOnIdle { assertEquals(1, settingsOpened) }
        header.performClick()
        target.assertIsDisplayed().performClick()
        target.assertDoesNotExist()
        ui.runOnIdle { assertEquals(listOf(other), selected) }
    }

    @Test fun drawerShowsTheCurrentTreeRowEachTimeItOpens() {
        val panes = List(16) { Pane("local", "t$it", "Pane $it", "p$it", workspace = "Main") }
        val merged = Pane("remote", "t0", "Remote shell", "p0", workspace = "Remote workspace")
        val selected = mutableStateOf(panes[14])
        val open = mutableStateOf(true)
        ui.setContent {
            BeardrTheme {
                Box(Modifier.height(320.dp)) {
                    if (open.value) Panel(280.dp, selected.value, panes.take(8), panes + merged, {}, {}, null,
                        close = { open.value = false })
                }
            }
        }
        ui.onNodeWithText("Pane 14").assertIsDisplayed()
        ui.onNodeWithText("최근 pane").assertIsNotDisplayed()
        ui.onNodeWithContentDescription("pane 목록 닫기").performClick()
        ui.onNodeWithText("Pane 14").assertDoesNotExist()
        ui.runOnIdle { selected.value = merged; open.value = true }
        ui.onNodeWithText("Remote workspace").assertIsDisplayed()
        ui.onNodeWithText("최근 pane").assertIsNotDisplayed()
        ui.onNodeWithContentDescription("pane 목록 닫기").performClick()
        ui.onNodeWithText("Remote workspace").assertDoesNotExist()
        ui.runOnIdle { selected.value = merged.copy(terminal = "missing"); open.value = true }
        ui.onNodeWithText("최근 pane").assertIsDisplayed()
    }

    @Test fun overviewShowsLiveSummariesWithoutReadingTerminalInput() {
        val pane = Pane("local", "t1", "Agent", "p1", agent = "omp", summary = "빌드를 확인합니다.")
        val other = pane.copy(terminal = "t2", id = "p2", label = "Other", summary = "")
        var reads = 0
        val reader = PanePreviewReader { reads++; "────────\n입력 중인 내용\n────────" }
        ui.setContent {
            BeardrTheme {
                CompositionLocalProvider(LocalPanePreview provides reader) {
                    OverviewPicker(OverviewView(), "local", listOf(pane, other), null, {}, {}, {}, {}, null)
                }
            }
        }
        ui.onNodeWithText("빌드를 확인합니다.").performScrollTo().assertIsDisplayed()
        ui.onNodeWithText("작업 요약 없음").performScrollTo().assertIsDisplayed()
        ui.runOnIdle { assertEquals(0, reads) }
    }

    @Test fun railDoesNotScrollToTheCurrentPaneOnEntry() {
        val panes = List(16) { Pane("local", "t$it", "Pane $it", "p$it", workspace = "Main") }
        ui.setContent {
            BeardrTheme {
                Box(Modifier.height(320.dp)) {
                    Panel(280.dp, panes.last(), panes.take(8), panes, {}, {}, null)
                }
            }
        }
        ui.onNodeWithText("최근 pane").assertIsDisplayed()
        ui.onNodeWithText("Pane 15").assertIsNotDisplayed()
    }

    @Test fun settingsShowsTheCurrentHostAndOffersManagementActions() {
        val current = requireNotNull(HostIdentity.parse("https://xn--bj0bj06e.example.test"))
        val other = requireNotNull(HostIdentity.parse("https://xn--bcher-kva.example.test"))
        val calls = mutableListOf<String>()
        ui.setContent {
            BeardrTheme {
                val context = LocalContext.current
                SettingsScreen(remember(context) { KeyPreferences(context) }, null, false, CrashConsent.OFF,
                    {}, {}, {}, {}, {}, false, "", {}, PiBindings(), "", null, false,
                    false, emptyMap(), emptyList(), false, { _, _ -> }, privacyPolicy = null,
                    hostActions = SettingsHostActions(listOf(current, other), current,
                        { calls.add("diagnose:${it.origin}") }, { calls.add("manage:${it.origin}") }, { calls.add("add") }))
            }
        }
        ui.onNodeWithText("현재 연결").assertIsDisplayed()
        ui.onNodeWithText("https://한글.example.test").assertIsDisplayed()
        ui.onNodeWithContentDescription("연결 진단: https://bücher.example.test").performScrollTo().performClick()
        ui.onNodeWithContentDescription("호스트 관리: https://bücher.example.test").performScrollTo().performClick()
        ui.onNodeWithText("호스트 추가").performScrollTo().performClick()
        ui.runOnIdle { assertEquals(listOf("diagnose:${other.origin}", "manage:${other.origin}", "add"), calls) }
    }

    @Test fun failedHostDiagnosisOffersRetryAndRecovery() {
        val target = requireNotNull(HostIdentity.parse("https://xn--bcher-kva.example.test"))
        val previous = requireNotNull(HostIdentity.parse("https://xn--bj0bj06e.example.test"))
        var retried = false
        var recovered: HostIdentity? = null
        ui.setContent {
            BeardrTheme {
                Diagnosis(emptyMap(), false, false, {}, {}, {}, host = target, retry = { retried = true },
                    recovery = previous, reconnect = { recovered = it })
            }
        }
        ui.onNodeWithText("연결 실패").assertIsDisplayed()
        ui.onNodeWithText("다시 시도").performScrollTo().performClick()
        ui.onNodeWithContentDescription("다시 연결: https://한글.example.test").performScrollTo().performClick()
        ui.runOnIdle { assertEquals(true, retried); assertEquals(previous, recovered) }
    }

    @Test fun privacyPolicyRowIsShownOnlyWhenConfigured() {
        val showPolicy = mutableStateOf(false)
        var opened = false
        ui.setContent {
            BeardrTheme {
                val context = LocalContext.current
                SettingsScreen(remember(context) { KeyPreferences(context) }, null, false, CrashConsent.OFF,
                    {}, {}, {}, {}, {}, false, "", {}, PiBindings(emptyMap()), "", null, false,
                    false, emptyMap(), emptyList(), false, { _, _ -> },
                    privacyPolicy = if (showPolicy.value) ({ opened = true }) else null)
            }
        }
        ui.onNodeWithText("개인정보처리방침").assertDoesNotExist()
        ui.runOnIdle { showPolicy.value = true }
        ui.onNodeWithText("개인정보처리방침").performScrollTo().performClick()
        ui.runOnIdle { assertEquals(true, opened) }
        ui.runOnIdle { showPolicy.value = false }
        ui.onNodeWithText("개인정보처리방침").assertDoesNotExist()
    }

    @Test fun nativeCrashConsentRequiresSeparateChoice() {
        var chosen: CrashConsent? = null
        ui.setContent { BeardrTheme { FirstConsent(true) { chosen = it } } }
        ui.onNodeWithText("네이티브 크래시 보고에 동의합니다").assertDoesNotExist()
        ui.onNodeWithText("앱 크래시 보고에 동의합니다").performClick()
        ui.onNodeWithText("동의하고 계속").performClick()
        ui.runOnIdle { assertEquals(CrashConsent.MANAGED, chosen) }
    }
}
