"use client";

import { useTranslation } from "@flow-like/locales";
import { TriangleAlert } from "lucide-react";
import { Component, type ErrorInfo, type ReactNode } from "react";
import { captureTelemetryError } from "../../lib/telemetry/errors";
import { cn } from "../../lib/utils";

interface RenderBoundaryProps {
	/** Names the failing surface in telemetry. */
	culprit: string;
	/** A new value clears a caught error, so the next update renders again. */
	resetKey: unknown;
	/** Replaces the default notice; `retry` renders the children again. */
	fallback?: (error: Error, retry: () => void) => ReactNode;
	className?: string;
	children?: ReactNode;
}

interface RenderBoundaryState {
	error: Error | null;
}

/**
 * Keeps a render error inside the element that threw. Without a boundary in
 * between, React unmounts everything up to the route's error page.
 */
export class RenderBoundary extends Component<
	RenderBoundaryProps,
	RenderBoundaryState
> {
	state: RenderBoundaryState = { error: null };

	static getDerivedStateFromError(error: Error): RenderBoundaryState {
		return { error };
	}

	componentDidCatch(error: Error, info: ErrorInfo): void {
		captureTelemetryError(error, {
			culprit: this.props.culprit,
			context: { componentStack: info.componentStack },
		});
	}

	componentDidUpdate(previous: RenderBoundaryProps): void {
		if (this.state.error && previous.resetKey !== this.props.resetKey) {
			this.setState({ error: null });
		}
	}

	private readonly retry = () => this.setState({ error: null });

	render(): ReactNode {
		const { error } = this.state;
		if (!error) return this.props.children;
		if (this.props.fallback) return this.props.fallback(error, this.retry);
		return (
			<RenderFailureNotice
				className={this.props.className}
				onRetry={this.retry}
			/>
		);
	}
}

function RenderFailureNotice({
	className,
	onRetry,
}: Readonly<{ className?: string; onRetry: () => void }>) {
	const { t } = useTranslation("common");
	return (
		<div
			role="alert"
			data-fl-render-failure
			className={cn(
				"flex items-center gap-2 rounded-md border border-dashed border-destructive/40 px-3 py-2 text-xs text-muted-foreground",
				className,
			)}
		>
			<TriangleAlert className="size-3.5 shrink-0 text-destructive" />
			<span className="flex-1">
				{t("somethingWentWrong", "Something went wrong")}
			</span>
			<button
				type="button"
				onClick={onRetry}
				className="rounded px-2 py-0.5 text-foreground hover:bg-muted focus-visible:outline-2 focus-visible:outline-ring"
			>
				{t("tryAgain", "Try again")}
			</button>
		</div>
	);
}
