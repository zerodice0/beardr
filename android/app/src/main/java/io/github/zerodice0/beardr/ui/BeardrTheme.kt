package io.github.zerodice0.beardr.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.compose.ui.platform.LocalView

internal object Ink {
    val screen = Color(0xFF101A21)
    val bezel = Color(0xFF0B1318)
    val key = Color(0xFF18262E)
    val keyPressed = Color(0xFF22403F)
    val seam = Color.White.copy(alpha = .07f)
    val edge = Color.White.copy(alpha = .14f)
    val glyph = Color(0xFFE6EEE9)
    val dim = Color(0xFF93A7A6)
    val faint = Color(0xFF74898B)
    val summary = Color(0xFF809395)
    val mint = Color(0xFF91DDCB)
    val amber = Color(0xFFFFCE94)
    val coral = Color(0xFFFF9F8F)
    val lift = Color(0xFF1D2E37)
    val danger = Color(0xFFFF7F91)
    val curtain = Color(0xFF050A0D).copy(alpha = .55f)
    val modal = Color(0xFF050A0D).copy(alpha = .78f)
}

internal val Strong = FontWeight(650)
internal fun lettering(size: Int = 13, weight: FontWeight = FontWeight.Normal, mono: Boolean = false) =
    TextStyle(fontSize = size.sp, lineHeight = (if (size >= 20) size * 1.3f else size * 1.45f).sp,
        fontWeight = weight, letterSpacing = 0.sp, fontFamily = if (mono) FontFamily.Monospace else FontFamily.Default,
        fontFeatureSettings = if (mono) "tnum" else null)

private val colors = darkColorScheme(primary = Ink.mint, onPrimary = Ink.screen, background = Ink.bezel,
    surface = Ink.bezel, surfaceContainer = Ink.bezel, surfaceContainerHigh = Ink.bezel,
    surfaceContainerHighest = Ink.bezel, surfaceContainerLow = Ink.bezel, surfaceContainerLowest = Ink.bezel,
    surfaceVariant = Ink.key, onSurface = Ink.glyph, onBackground = Ink.glyph, onSurfaceVariant = Ink.dim,
    outline = Ink.edge, outlineVariant = Ink.seam, error = Ink.amber, onError = Ink.screen, scrim = Ink.modal,
    surfaceTint = Ink.bezel)
private val type = Typography(bodySmall = lettering(12), bodyMedium = lettering(), bodyLarge = lettering(16),
    labelSmall = lettering(11), labelMedium = lettering(12), labelLarge = lettering(),
    titleSmall = lettering(14, Strong), titleMedium = lettering(15, Strong), titleLarge = lettering(20, Strong),
    headlineSmall = lettering(20), headlineMedium = lettering(24), headlineLarge = lettering(28),
    displaySmall = lettering(32), displayMedium = lettering(40), displayLarge = lettering(48))

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
internal fun BeardrTheme(content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = colors, typography = type) {
        CompositionLocalProvider(LocalRippleConfiguration provides null, LocalTonalElevationEnabled provides false) {
            Box(Modifier.fillMaxSize().background(Ink.bezel), content = { content() })
        }
    }
}

@Composable
internal fun Copy(text: String, modifier: Modifier = Modifier, size: Int = 13, color: Color = Ink.glyph,
    weight: FontWeight = FontWeight.Normal, mono: Boolean = false, lines: Int = Int.MAX_VALUE,
    textAlign: TextAlign = TextAlign.Start) {
    Text(text, modifier, color = color, style = lettering(size, weight, mono), maxLines = lines,
        textAlign = textAlign, overflow = TextOverflow.Ellipsis)
}

@Composable
internal fun Tap(modifier: Modifier = Modifier, enabled: Boolean = true, label: String? = null,
    role: Role = Role.Button, takeFocus: Boolean = true, onClick: () -> Unit,
    onLongClick: (() -> Unit)? = null, onLongClickLabel: String? = null, content: @Composable BoxScope.(Boolean) -> Unit) {
    val source = remember { MutableInteractionSource() }
    val pressed by source.collectIsPressedAsState()
    val focused by source.collectIsFocusedAsState()
    val keyboard = LocalInputModeManager.current.inputMode == InputMode.Keyboard
    Box(modifier.defaultMinSize(minWidth = 48.dp, minHeight = 48.dp)
        .then(if (label == null) Modifier else Modifier.semantics { contentDescription = label })
        .border(if (focused && keyboard) 2.dp else 0.dp,
            if (focused && keyboard) Ink.mint else Color.Transparent, RoundedCornerShape(8.dp))
        .then(if (takeFocus) Modifier else Modifier.focusProperties { canFocus = false })
        .then(if (onLongClick == null) Modifier.clickable(source, null, enabled, role = role, onClick = onClick)
            else Modifier.combinedClickable(source, null, enabled, role = role, onClick = onClick,
                onLongClickLabel = onLongClickLabel, onLongClick = onLongClick)),
        contentAlignment = Alignment.Center) { content(pressed) }
}

@Composable
internal fun Action(text: String, modifier: Modifier = Modifier, primary: Boolean = false, enabled: Boolean = true,
    outline: Boolean = false, takeFocus: Boolean = true, label: String? = null, destructive: Boolean = false,
    onClick: () -> Unit) {
    Tap(modifier, enabled, label = label, takeFocus = takeFocus, onClick = onClick) { down ->
        val shape = RoundedCornerShape(6.dp)
        val fill = when { primary && enabled && !destructive -> Ink.mint; outline -> Color.Transparent; else -> Ink.key }
        val fg = when {
            !enabled -> Ink.faint
            destructive -> Ink.amber
            primary -> Ink.screen
            outline -> Ink.mint
            else -> Ink.glyph
        }
        Box(Modifier.matchParentSize().background(fill, shape).border(1.dp,
            when { down -> Color.White.copy(alpha = .24f); outline -> Ink.mint.copy(alpha = .40f); else -> Ink.edge }, shape))
        Copy(text, Modifier.padding(horizontal = 12.dp, vertical = 8.dp), color = fg,
            weight = if (primary || outline) FontWeight.SemiBold else FontWeight.Normal)
    }
}

@Composable
internal fun IconTap(symbol: String, label: String, modifier: Modifier = Modifier, enabled: Boolean = true,
    active: Boolean = false, takeFocus: Boolean = true, framed: Boolean = false, action: () -> Unit) {
    IconTapFace(label, modifier, enabled, active, takeFocus, framed, action) { tint ->
        Text(symbol, color = tint, style = lettering(20), modifier = Modifier.semantics { }, softWrap = false)
    }
}

@Composable
internal fun IconTap(vector: ImageVector, label: String, enabled: Boolean = true,
    takeFocus: Boolean = true, action: () -> Unit) {
    IconTapFace(label, Modifier, enabled, false, takeFocus, false, action) { tint ->
        Icon(vector, contentDescription = null, tint = tint)
    }
}

@Composable
private fun IconTapFace(label: String, modifier: Modifier, enabled: Boolean, active: Boolean,
    takeFocus: Boolean, framed: Boolean, action: () -> Unit, content: @Composable (Color) -> Unit) {
    Tap(modifier.size(48.dp), enabled, label, takeFocus = takeFocus, onClick = action) { pressed ->
        val shape = RoundedCornerShape(6.dp)
        if (framed) Box(Modifier.matchParentSize().background(if (enabled || pressed) Ink.key else Color.Transparent, shape)
            .border(1.dp, if (enabled) Ink.edge else Ink.seam, shape))
        else if (pressed || active) Box(Modifier.matchParentSize().background(Ink.key, RoundedCornerShape(8.dp)))
        content(if (!enabled) Ink.faint.copy(alpha = .35f) else if (active) Ink.mint else if (pressed) Ink.glyph else Ink.dim)
    }
}

@Composable internal fun Seam() = HorizontalDivider(thickness = 1.dp, color = Ink.seam)

@Composable
internal fun Mark(muted: Boolean = false, size: Int = 14) = Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
    Copy("›_", color = Ink.mint, mono = true, weight = Strong, size = size)
    Copy("beardr", color = if (muted) Ink.dim else Ink.glyph, weight = Strong, size = size)
}

@Composable internal fun Heading(title: String, size: Int = 20) =
    Copy(title, Modifier.semantics { heading() }, size, weight = Strong)

@Composable
internal fun Field(label: String, value: String, change: (String) -> Unit, modifier: Modifier = Modifier,
    error: Boolean = false, mono: Boolean = false, keyboard: KeyboardOptions = KeyboardOptions.Default,
    transform: VisualTransformation = VisualTransformation.None, fill: Color = Ink.screen, placeholder: String? = null,
    keyboardActions: KeyboardActions = KeyboardActions.Default) {
    val source = remember { MutableInteractionSource() }
    val focused by source.collectIsFocusedAsState()
    val shape = RoundedCornerShape(6.dp)
    Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        if (label.isNotEmpty()) Copy(label, size = 12, color = Ink.dim)
        BasicTextField(value, change, Modifier.fillMaxWidth().semantics { if (label.isNotEmpty()) contentDescription = label },
            singleLine = true, keyboardOptions = keyboard, keyboardActions = keyboardActions, visualTransformation = transform,
            textStyle = lettering(if (mono) 20 else 16, mono = mono).copy(color = Ink.glyph),
            cursorBrush = SolidColor(Ink.mint), interactionSource = source) { inner ->
            Box(Modifier.fillMaxWidth().heightIn(min = 48.dp).background(fill, shape)
                .border(if (focused) 2.dp else 1.dp, if (error) Ink.amber else if (focused) Ink.mint else Ink.edge, shape)
                .padding(horizontal = 8.dp, vertical = 6.dp), contentAlignment = Alignment.CenterStart) {
                if (value.isEmpty() && placeholder != null) Copy(placeholder, size = 16, color = Ink.faint, lines = 1)
                inner()
            }
        }
    }
}

@Composable
internal fun Chevron(up: Boolean = false, color: Color = Ink.dim) {
    androidx.compose.foundation.Canvas(Modifier.size(14.dp, 8.dp)) {
        val edge = if (up) size.height * .75f else size.height * .25f
        val center = size.height - edge
        val from = androidx.compose.ui.geometry.Offset(size.width * .12f, edge)
        val mid = androidx.compose.ui.geometry.Offset(size.width / 2, center)
        val to = androidx.compose.ui.geometry.Offset(size.width * .88f, edge)
        drawLine(color, from, mid, 1.5.dp.toPx(), androidx.compose.ui.graphics.StrokeCap.Round)
        drawLine(color, mid, to, 1.5.dp.toPx(), androidx.compose.ui.graphics.StrokeCap.Round)
    }
}

@Composable
internal fun Select(label: String, selected: String, options: List<String>, modifier: Modifier = Modifier,
    groups: Map<String, List<String>> = emptyMap(), showLabel: Boolean = true, choose: (String) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        if (showLabel && label.isNotEmpty()) Copy(label, size = 12, color = Ink.dim)
        BoxWithConstraints {
            val menuShape = RoundedCornerShape(6.dp)
            val menuSize = if (groups.isEmpty()) Modifier else Modifier.width(maxWidth).heightIn(max = 240.dp)
            Tap(Modifier.fillMaxWidth().background(Ink.screen, menuShape)
                .border(1.dp, Ink.edge, RoundedCornerShape(6.dp)),
                label = label.takeIf(String::isNotEmpty), onClick = { expanded = true }) {
                Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Copy(selected, Modifier.weight(1f), size = 16, lines = 1)
                    Chevron(up = expanded)
                }
            }
            DropdownMenu(expanded, { expanded = false }, offset = DpOffset(0.dp, 2.dp),
                modifier = menuSize.border(1.dp, Ink.edge, menuShape), shape = menuShape,
                containerColor = Ink.key, tonalElevation = 0.dp, shadowElevation = 0.dp) {
                (mapOf("" to options) + groups).forEach { (heading, items) ->
                    if (heading.isNotEmpty()) Copy(heading, Modifier.padding(horizontal = 12.dp, vertical = 5.dp), size = 11, color = Ink.dim)
                    items.forEach { item -> DropdownMenuItem(text = { Copy(item) }, onClick = { expanded = false; choose(item) }) }
                }
            }
        }
    }
}

@Composable
internal fun Modal(dismiss: () -> Unit, width: Int = 448, gutter: Int = 12, padding: Int = 16,
    content: @Composable ColumnScope.() -> Unit) {
    Dialog(dismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        val view = LocalView.current
        SideEffect {
            (view.parent as? DialogWindowProvider)?.window?.apply {
                setDimAmount(.78f)
                decorView.filterTouchesWhenObscured = true
            }
        }
        val shape = RoundedCornerShape(10.dp)
        Box(Modifier.fillMaxWidth().padding(horizontal = gutter.dp, vertical = 12.dp), contentAlignment = Alignment.Center) {
            Column(Modifier.widthIn(max = width.dp).fillMaxWidth().fillMaxHeight(.94f).wrapContentHeight()
                .clip(shape).background(Ink.bezel).border(1.dp, Ink.edge, shape).padding(padding.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp), content = content)
        }
    }
}
