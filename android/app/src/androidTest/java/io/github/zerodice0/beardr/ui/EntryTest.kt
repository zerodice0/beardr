package io.github.zerodice0.beardr.ui

import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertWidthIsAtLeast
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import io.github.zerodice0.beardr.connection.Pairing
import io.github.zerodice0.beardr.connection.Pane
import io.github.zerodice0.beardr.connection.PaneCatalog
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
