package io.github.zerodice0.beardr.ui

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Test

class KeyBarActionsTest {
    private val dpad = KeyCap(DPAD_SYMBOL, DPAD_KEY)

    @Test fun countsAllFixedButtonsAndCentersTheOverlayOverTheDirectionalPad() {
        val width = 360.dp
        val actions = KeyBarActions(attachImage = true, showKeyboard = true, dpad = dpad, gutter = 8.dp)
        assertEquals(3, actions.trailingCount)
        assertEquals(4, actions.count)
        assertEquals(106.dp, actions.overlayEnd(width))

        val withoutAttachment = actions.copy(attachImage = false)
        assertEquals(2, withoutAttachment.trailingCount)
        assertEquals(3, withoutAttachment.count)
        assertEquals(58.dp, withoutAttachment.overlayEnd(width))

        val withoutKeyboard = actions.copy(showKeyboard = false)
        assertEquals(2, withoutKeyboard.trailingCount)
        assertEquals(3, withoutKeyboard.count)
        assertEquals(58.dp, withoutKeyboard.overlayEnd(width))

        val collapseOnly = withoutKeyboard.copy(attachImage = false, dpad = null)
        assertEquals(1, collapseOnly.trailingCount)
        assertEquals(1, collapseOnly.count)
        assertEquals(2, collapseOnly.copy(mouseMode = true).count)
        assertEquals(actions.count, actions.copy(mouseMode = true).count)
    }

    @Test fun clampsTheOverlayToTheAvailableWidth() {
        val actions = KeyBarActions(attachImage = true, showKeyboard = true, dpad = dpad, gutter = 2.dp)
        assertEquals(100.dp, actions.overlayEnd(360.dp))
        assertEquals(40.dp, actions.overlayEnd(180.dp))
        assertEquals(0.dp, actions.overlayEnd(100.dp))
    }
}
