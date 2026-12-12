/** Brings the main window forward: the job asks the person for something only they may type. */
export async function showMainWindow() {
	try {
		const { getCurrentWindow } = await import("@tauri-apps/api/window");
		const window = getCurrentWindow();
		await window.unminimize();
		await window.show();
		await window.setFocus();
	} catch (error) {
		console.warn("[local-mcp] could not bring the window forward", error);
	}
}
