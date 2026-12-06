package io.github.zerodice0.beardr

import android.content.Context
import android.widget.Button
import android.widget.HorizontalScrollView
import android.widget.LinearLayout

/** The keys are deliberately not focus targets: pressing one keeps the same IME editor. */
internal class TerminalKeyBar(context: Context, input: TerminalInputView) : HorizontalScrollView(context) {
    init {
        isFocusable = false
        descendantFocusability = FOCUS_BLOCK_DESCENDANTS
        val row = LinearLayout(context)
        val keys = listOf("Esc" to "esc", "Tab" to "tab", "^C" to "ctrl+c", "←" to "left",
            "↑" to "up", "↓" to "down", "→" to "right", "Enter" to "enter", "키보드" to null)
        keys.forEach { (label, key) ->
            row.addView(Button(context).apply {
                text = label
                isAllCaps = false
                isFocusable = false
                minimumWidth = 0; minWidth = 0
                setOnClickListener { if (key == null) input.showKeyboard() else input.sendKey(key) }
            })
        }
        addView(row)
    }
}
