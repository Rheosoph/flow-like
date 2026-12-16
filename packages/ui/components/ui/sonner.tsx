"use client";

import { useTheme } from "next-themes";
import { Toaster as Sonner, type ToasterProps } from "sonner";

const Toaster = ({ ...props }: ToasterProps) => {
	const { theme = "system" } = useTheme();

	return (
		<Sonner
			theme={theme as ToasterProps["theme"]}
			className="toaster group"
			style={
				{
					"--normal-bg": "var(--popover)",
					"--normal-text": "var(--popover-foreground)",
					"--normal-border": "var(--border)",
				} as React.CSSProperties
			}
			toastOptions={{
				classNames: {
					toast:
						"[&>[data-content]]:flex-1 [&>[data-content]]:min-w-0 [&>[data-content]]:max-h-[40vh] [&>[data-content]]:overflow-y-auto",
					title: "[overflow-wrap:anywhere]",
					description: "w-full [overflow-wrap:anywhere]",
				},
			}}
			{...props}
		/>
	);
};

export { Toaster };
