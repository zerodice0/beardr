package io.github.zerodice0.beardr.ui

import android.content.Intent
import android.net.Uri
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import io.github.zerodice0.beardr.MainActivity
import io.github.zerodice0.beardr.storage.IdentityStore
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class DemoEntryTest {
    @get:Rule val ui = createEmptyComposeRule()

    @Test fun demoSurvivesBackgroundAndDefersAnExternalAddressUntilExit() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        assertTrue("Run this test with a fresh test app and no paired hosts", IdentityStore(context).hosts().isEmpty())
        val address = "https://demo-test.example"
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity(::assertLauncherIntent)
            waitForText("보고하지 않고 계속", "데모 보기")
            if (ui.onAllNodesWithText("보고하지 않고 계속").fetchSemanticsNodes().isNotEmpty()) {
                ui.onNodeWithText("보고하지 않고 계속").performClick()
                assertEquals(CrashConsent.OFF, CrashReporting(context).consent)
            }
            waitForText("데모 보기")
            ui.onNodeWithText("데모 보기").performClick()
            waitForText("나가기")
            scenario.moveToState(Lifecycle.State.CREATED).moveToState(Lifecycle.State.RESUMED)
            ui.onNodeWithText("나가기").assertExists()
            scenario.onActivity { activity ->
                activity.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("beardr://add?u=${Uri.encode(address)}"),
                    activity, MainActivity::class.java).putExtra("target", "test-only").addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP))
            }
            instrumentation.waitForIdleSync()
            ui.onNodeWithText(address).assertDoesNotExist()
            ui.onNodeWithText("나가기").performClick()
            waitForText(address)
            scenario.onActivity { activity ->
                assertLauncherIntent(activity)
                assertNull(activity.intent.extras)
            }
            ui.onNodeWithText("데모 보기").performClick()
            waitForText("나가기")
            ui.onNodeWithText("나가기").performClick()
            waitForText("데모 보기")
            assertTrue(IdentityStore(context).hosts().isEmpty())
        }
    }

    private fun assertLauncherIntent(activity: MainActivity) {
        val intent = activity.intent
        assertEquals(Intent.ACTION_MAIN, intent.action)
        assertTrue(intent.hasCategory(Intent.CATEGORY_LAUNCHER))
        assertEquals(activity.componentName, intent.component)
        assertNull(intent.data)
    }

    private fun waitForText(vararg values: String) {
        ui.waitUntil(5_000) { values.any { ui.onAllNodesWithText(it).fetchSemanticsNodes().isNotEmpty() } }
    }
}
