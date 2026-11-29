package io.github.schallophy.litespeak.model

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NotificationPolicyTest {
    @Test
    fun private_messages_and_pokes_always_notify() {
        assertTrue(shouldNotifyMessage(ChatScope.Private, false, "hi", "ann"))
        assertTrue(shouldNotifyMessage(ChatScope.Channel, true, "", "ann"))
    }

    @Test
    fun public_chat_only_notifies_when_named() {
        assertTrue(shouldNotifyMessage(ChatScope.Channel, false, "ann can you hear me?", "ann"))
        assertTrue(shouldNotifyMessage(ChatScope.Server, false, "ANN: check this", "ann"))
        assertFalse(shouldNotifyMessage(ChatScope.Channel, false, "anyone here?", "ann"))
        assertFalse(shouldNotifyMessage(ChatScope.Channel, false, "mention", ""))
    }
}
