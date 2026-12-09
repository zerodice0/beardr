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
    }
}
