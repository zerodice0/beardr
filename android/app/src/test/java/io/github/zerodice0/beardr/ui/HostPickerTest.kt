package io.github.zerodice0.beardr.ui

import io.github.zerodice0.beardr.connection.HostIdentity
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class HostPickerTest {
    private val desktop = requireNotNull(HostIdentity.parse("https://desktop.example.test"))
    private val laptop = requireNotNull(HostIdentity.parse("https://laptop.example.test:8443"))
    private val lan = requireNotNull(HostIdentity.parse("https://192.168.0.10:8443", "1".repeat(64)))

    @Test fun pickerNeedsTwoSavedHostsAndASavedCurrentHost() {
        val fail: (HostIdentity) -> Unit = { error("Unexpected host switch") }
        assertNull(HostPicker.forHosts(listOf(), null, fail))
        assertNull(HostPicker.forHosts(listOf(desktop), desktop, fail))
        assertNull(HostPicker.forHosts(listOf(desktop, laptop), null, fail))
        assertNull(HostPicker.forHosts(listOf(desktop, laptop), lan, fail))
    }

    @Test fun pickerSwitchesOnlyToADifferentSavedHost() {
        val selected = mutableListOf<HostIdentity>()
        val picker = requireNotNull(HostPicker.forHosts(listOf(desktop, laptop), desktop) { selected.add(it) })
        picker.select(desktop)
        picker.select(lan)
        picker.select(laptop)
        assertEquals(listOf(laptop), selected)
    }

    @Test fun displayNameUsesFirstDnsLabelButPreservesLanAddress() {
        assertEquals("laptop", laptop.shortName)
        assertEquals("192.168.0.10", lan.shortName)
        assertEquals(lan.origin, lan.displayOrigin)
    }

    @Test fun unicodeHostLabelDoesNotChangeCanonicalAddress() {
        val host = requireNotNull(HostIdentity.parse("https://xn--bcher-kva.example.test:8443"))
        assertEquals("bücher", host.shortName)
        assertEquals("https://bücher.example.test:8443", host.displayOrigin)
        assertEquals("https://xn--bcher-kva.example.test:8443", host.origin)
        assertEquals("xn--bcher-kva.example.test", host.name)
        assertEquals("한글.example.test", displayDnsName("xn--bj0bj06e.example.test"))
    }

    @Test fun undecodableLabelsRetainTheirAsciiSpelling() {
        assertEquals("xn--not_valid.bücher.example", displayDnsName("xn--not_valid.xn--bcher-kva.example"))
        assertEquals("xn--a.example", displayDnsName("xn--a.example"))
    }
}
