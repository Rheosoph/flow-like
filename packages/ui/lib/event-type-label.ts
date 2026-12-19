const EVENT_TYPE_LABELS: Readonly<Record<string, string>> = {
	simple_chat: "Chat UI",
	teams: "Teams Bot",
	geolocation: "Location Region",
	inbound_email: "Inbound Email",
	table_rows_added: "Rows Added to Table",
	files_added: "Files Added to Folder",
};

export function formatEventTypeLabel(eventType: string): string {
	return (
		EVENT_TYPE_LABELS[eventType] ??
		eventType
			.replace(/_/g, " ")
			.replace(/\b\w/g, (character) => character.toUpperCase())
	);
}
