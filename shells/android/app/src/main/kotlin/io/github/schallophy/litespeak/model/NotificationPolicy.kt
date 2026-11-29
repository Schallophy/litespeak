package io.github.schallophy.litespeak.model

/**
 * Whether an incoming chat line should raise a notification while the app is
 * in the background.
 *
 * Private messages and pokes are addressed to this user, so they always count.
 * Channel and server chat is public and a busy server would turn every line
 * into a buzz; only a line that names this user is worth interrupting for.
 */
internal fun shouldNotifyMessage(
    scope: ChatScope,
    poke: Boolean,
    text: String,
    ownNickname: String,
): Boolean = when {
    poke -> true
    scope == ChatScope.Private -> true
    ownNickname.isBlank() -> false
    else -> text.contains(ownNickname, ignoreCase = true)
}
