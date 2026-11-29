package io.github.schallophy.litespeak

/**
 * Retry policy for an unexpected disconnect.
 *
 * A short first wait covers a Wi-Fi/cellular handoff, then the interval doubles
 * to a 30 s ceiling. A handful of attempts is enough to ride out a network
 * blip without keeping the radio and a foreground service busy forever.
 */
internal const val MAX_AUTO_RECONNECT_ATTEMPTS = 6

internal fun autoReconnectDelayMs(attempt: Int): Long =
    minOf(2_000L shl attempt.coerceIn(0, 4), 30_000L)
