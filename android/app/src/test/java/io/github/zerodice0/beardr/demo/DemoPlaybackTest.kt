package io.github.zerodice0.beardr.demo

import java.io.File
import java.util.Base64
import java.util.jar.JarFile
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class DemoPlaybackTest {
    private val fixture = File(requireNotNull(System.getProperty("beardr.demoFixture"))).readText()

    private val catalog = DemoCatalog(File(requireNotNull(System.getProperty("beardr.demoPanes"))).readText())
    private val demoPanes = catalog.panes

    @Test fun loadsTheSharedPaneMetadataAndKeybindings() {
        assertEquals(listOf("local/p1", "local/p2", "local/p3", "local/p4", "review/p1", "quiet/p1", "wsl/p1"),
            demoPanes.map { "${it.host}/${it.id}" })
        assertEquals(listOf("linux", "macos", "linux", "wsl"), demoPanes.map { it.host to it.hostPlatform }.distinct().map { it.second })
        assertEquals(listOf("ctrl+shift+x", "shift+tab"), catalog.bindings("review")["app.thinking.cycle"])
        assertEquals(emptyList<String>(), catalog.bindings("quiet")["app.thinking.cycle"])
        assertTrue(catalog.bindings("local").isEmpty())
    }

    @Test fun replaysTheWebRecordingForEachSyntheticPane() {
        val frames = mutableListOf<Pair<ByteArray, Boolean>>()
        val demo = DemoPlayback(fixture, catalog) { bytes, snapshot -> frames += bytes to snapshot }
        val vt = Base64.getDecoder().decode(JSONObject(fixture).getString("attachBase64"))
        assertEquals(setOf("local", "review", "quiet", "wsl"), demoPanes.map { it.host }.toSet())
        assertEquals(setOf("working", "", "done", "blocked", "idle"), demoPanes.map { it.agentStatus }.toSet())
        assertEquals(7, demoPanes.map { it.host to it.terminal }.distinct().size)
        demoPanes.forEach(demo::select)
        assertEquals(demoPanes.size, frames.size)
        for ((bytes, snapshot) in frames) {
            assertTrue(snapshot)
            assertArrayEquals(vt, bytes.copyOf(vt.size))
            assertTrue(bytes.decodeToString().endsWith("beardr›\u001b[0m "))
        }
    }

    @Test fun echoesSafeTextAndKeysOnlyWhileTheDemoIsOpen() {
        val frames = mutableListOf<String>()
        val demo = DemoPlayback(fixture, catalog) { bytes, snapshot -> if (!snapshot) frames += bytes.decodeToString() }
        demo.text("ignored")
        demo.select(demoPanes.first())
        demo.text("\u001b[?25;1R")
        demo.text("한글\n😀\t\u007f\u0003")
        demo.text("\u001b[200~paste\u0001\u001b[201~")
        demo.key("ctrl+left")
        demo.close()
        demo.text("ignored again")
        demo.key("up")
        assertEquals(listOf("한글\r\n😀    \b \b", "paste", "\r\n\u001b[38;2;145;221;203mkey›\u001b[0m ctrl+left\r\nbeardr› "), frames)
    }

    @Test fun demoClassesHaveNoDirectDependencyOnLiveServicesOrPersistence() {
        val source = requireNotNull(DemoPlayback::class.java.protectionDomain?.codeSource)
        val root = File(source.location.toURI())
        val pkg = "io/github/zerodice0/beardr/"
        val shared = setOf("ui/WorkbenchKt", "ui/WorkbenchTerminal", "TerminalInputView", "TerminalTouchSelection")
        fun checked(name: String): Boolean = name.startsWith(pkg) && name.endsWith(".class") &&
            (name.startsWith("${pkg}demo/") || name.removePrefix(pkg).substringBefore('$').removeSuffix(".class") in shared)
        val classes = if (root.isDirectory) {
            root.resolve(pkg).walkTopDown().filter { checked(it.relativeTo(root).invariantSeparatorsPath) }
                .associate { it.relativeTo(root).invariantSeparatorsPath to it.readText(Charsets.ISO_8859_1) }
        } else JarFile(root).use { jar ->
            jar.entries().asSequence().filter { checked(it.name) }.associate {
                it.name to jar.getInputStream(it).bufferedReader(Charsets.ISO_8859_1).use { reader -> reader.readText() }
            }
        }
        for (name in shared + "demo/DemoScreenKt") assertTrue("Missing $name in the boundary check", "$pkg$name.class" in classes)
        val forbidden = listOf("okhttp3/", "java/net/", "javax/net/", "java/security/KeyStore", "AndroidKeyStore",
            "beardr/connection/Gateway", "beardr/push/", "beardr/storage/", "beardr/ui/LiveImageAttachmentKt",
            "beardr/TerminalClipboardKt", "android/content/ClipboardManager", "setPrimaryClip",
            "getSharedPreferences", "getFilesDir", "getNoBackupFilesDir", "startActivity")
        for ((name, classData) in classes) {
            for (dependency in if (name.startsWith("${pkg}demo/")) forbidden + "beardr/connection/TerminalConnection" else forbidden) assertFalse("$name references $dependency", dependency in classData)
        }
    }
}
