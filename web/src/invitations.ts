export function invitationLink(text: string) {
  return text.match(/locall:\/\/invite\/[\w-]+\/[\w-]+/)?.[0];
}

// The first link identifies the invitation. Keep its surrounding text for display.
export function invitationKey(text: string) {
  return invitationLink(text) ?? text.trim();
}

export function isShareInvitation(value: string) {
  return value.startsWith('locall://invite/share/');
}
