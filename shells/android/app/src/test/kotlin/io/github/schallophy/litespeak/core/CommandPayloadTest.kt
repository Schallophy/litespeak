package io.github.schallophy.litespeak.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The command payload's value encoding.
 *
 * A list used to become `toString()` and a number lost its fraction, so
 * `set_whisper_targets` never parsed and a 0.5 gain arrived as 0. Whisper
 * targets are lists of maps, which is exactly the shape this protects.
 */
class CommandPayloadTest {
    @Test
    fun lists_and_maps_stay_json_and_numbers_keep_their_fraction() {
        val payload = jsonValue(
            mapOf(
                "clients" to listOf(1, 2),
                "groups" to listOf(
                    mapOf(
                        "type" to "channel_commander",
                        "target" to "all_channels",
                        "id" to 0L,
                    ),
                ),
                "gain" to 0.5f,
                "missing" to null,
            ),
        )

        assertEquals(
            """{"clients":[1,2],"groups":[{"type":"channel_commander","target":"all_channels","id":0}],"gain":0.5,"missing":null}""",
            payload.toString(),
        )
        val obj = payload as JsonObject
        assertTrue(obj["groups"] is JsonArray)
        assertEquals(JsonNull, obj["missing"])
        assertEquals(JsonPrimitive(0.5f), obj["gain"])
    }
}
