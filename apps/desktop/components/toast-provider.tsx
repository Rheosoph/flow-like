"use client";

import type { IIntercomEvent } from "@flow-like/flow-like-ui";
import {
	type ProgressToastData,
	finishAllProgressToasts,
	showFlowToastEvent,
	showProgressToast,
} from "@flow-like/flow-like-ui";
import { type Event, type UnlistenFn, listen } from "@tauri-apps/api/event";
import { useEffect } from "react";

export default function ToastProvider() {
	useEffect(() => {
		const subscriptions: (Promise<UnlistenFn> | undefined)[] = [];

		const unlistenToast = listen("toast", (events: Event<IIntercomEvent[]>) => {
			for (const event of events.payload) {
				showFlowToastEvent(event.payload);
			}
		});

		const unlistenProgress = listen(
			"progress",
			(events: Event<IIntercomEvent[]>) => {
				const progressEvents: ProgressToastData[] = events.payload.map(
					(event) => event.payload,
				);
				for (const event of progressEvents) {
					showProgressToast(event);
				}
			},
		);

		const unlistenCompleted = listen(
			"completed",
			(_events: Event<IIntercomEvent[]>) => {
				finishAllProgressToasts(true);
			},
		);

		const unlistenError = listen(
			"error",
			(_events: Event<IIntercomEvent[]>) => {
				finishAllProgressToasts(false);
			},
		);

		subscriptions.push(
			unlistenToast,
			unlistenProgress,
			unlistenCompleted,
			unlistenError,
		);

		return () => {
			(async () => {
				for await (const subscription of subscriptions) {
					if (subscription) subscription();
				}
			})();
		};
	}, []);

	return null;
}
