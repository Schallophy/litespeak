package io.github.schallophy.litespeak

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class AutoReconnectTest {
    @Test
    fun backoff_starts_short_and_stops_growing_at_thirty_seconds() {
        assertEquals(2_000L, autoReconnectDelayMs(0))
        assertEquals(4_000L, autoReconnectDelayMs(1))
        assertEquals(8_000L, autoReconnectDelayMs(2))
        assertEquals(16_000L, autoReconnectDelayMs(3))
        assertEquals(30_000L, autoReconnectDelayMs(4))
        assertEquals(30_000L, autoReconnectDelayMs(99))
    }

    @Test
    fun the_retry_budget_is_bounded() {
        assertTrue(MAX_AUTO_RECONNECT_ATTEMPTS in 1..10)
    }
}
