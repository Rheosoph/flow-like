"use client";

import { useTranslation } from "@flow-like/locales";
import type {
	WidgetCameraFacing,
	WidgetRequestErrorCode,
} from "@flow-like/widget-sdk";
import { CameraIcon, SwitchCameraIcon } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { cn } from "../../lib/utils";
import { Button } from "../ui/button";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "../ui/dialog";
import {
	type MicroWidgetCameraRequest,
	type MicroWidgetCapturedPhoto,
	cameraErrorCode,
	photoSize,
} from "./micro-widget-camera";

function stopStream(stream: MediaStream | null) {
	for (const track of stream?.getTracks() ?? []) track.stop();
}

async function encodePhoto(
	video: HTMLVideoElement,
	maxSize: number,
	quality: number,
): Promise<MicroWidgetCapturedPhoto> {
	const { width, height } = photoSize(
		video.videoWidth,
		video.videoHeight,
		maxSize,
	);
	const canvas = document.createElement("canvas");
	canvas.width = width;
	canvas.height = height;
	const context = canvas.getContext("2d");
	if (!context) throw new Error("Canvas 2D is unavailable");
	context.drawImage(video, 0, 0, width, height);
	const blob = await new Promise<Blob | null>((resolve) =>
		canvas.toBlob(resolve, "image/jpeg", quality),
	);
	if (!blob) throw new Error("The frame could not be encoded");
	return { blob, width, height };
}

/**
 * The host's camera view for a widget's photo request. The widget never sees
 * the live camera, only the photo taken here.
 */
export function MicroWidgetCameraDialog({
	request,
	widgetName,
	onCapture,
	onClose,
}: {
	readonly request: MicroWidgetCameraRequest;
	readonly widgetName: string;
	readonly onCapture: (photo: MicroWidgetCapturedPhoto) => void;
	readonly onClose: (code: WidgetRequestErrorCode) => void;
}) {
	const { t } = useTranslation("common");
	const videoRef = useRef<HTMLVideoElement>(null);
	const [facing, setFacing] = useState<WidgetCameraFacing>(request.facing);
	const [stream, setStream] = useState<MediaStream | null>(null);
	const [failure, setFailure] = useState<WidgetRequestErrorCode | null>(null);
	const [cameras, setCameras] = useState(0);
	const [capturing, setCapturing] = useState(false);

	useEffect(() => {
		let live = true;
		let opened: MediaStream | null = null;
		setStream(null);
		setFailure(null);
		const media = globalThis.navigator?.mediaDevices;
		if (typeof media?.getUserMedia !== "function") {
			setFailure("unsupported");
			return;
		}
		media
			.getUserMedia({ video: { facingMode: { ideal: facing } }, audio: false })
			.then(async (next) => {
				if (!live) {
					stopStream(next);
					return;
				}
				opened = next;
				setStream(next);
				const devices = await media.enumerateDevices().catch(() => []);
				if (live)
					setCameras(
						devices.filter((device) => device.kind === "videoinput").length,
					);
			})
			.catch((error: unknown) => {
				if (live) setFailure(cameraErrorCode(error));
			});
		return () => {
			live = false;
			stopStream(opened);
		};
	}, [facing]);

	useEffect(() => {
		const video = videoRef.current;
		if (!video) return;
		video.srcObject = stream;
		if (stream) void video.play().catch(() => {});
	}, [stream]);

	const capture = useCallback(async () => {
		const video = videoRef.current;
		if (!video || !stream || video.videoWidth === 0) return;
		setCapturing(true);
		try {
			onCapture(await encodePhoto(video, request.maxSize, request.quality));
		} catch {
			onClose("failed");
		} finally {
			setCapturing(false);
		}
	}, [stream, request.maxSize, request.quality, onCapture, onClose]);

	return (
		<Dialog open onOpenChange={(open) => !open && onClose("cancelled")}>
			<DialogContent className="gap-3 sm:max-w-xl">
				<DialogHeader>
					<DialogTitle>
						{t("widgetCameraTitle", "Take a photo for {{widget}}", {
							widget: widgetName,
						})}
					</DialogTitle>
					<DialogDescription>
						{t(
							"widgetCameraDescription",
							"Only the photo you take is passed to the widget.",
						)}
					</DialogDescription>
				</DialogHeader>
				<div className="relative flex aspect-[4/3] w-full items-center justify-center overflow-hidden rounded-md bg-muted">
					<video
						ref={videoRef}
						muted
						playsInline
						autoPlay
						className={cn(
							"h-full w-full object-contain",
							facing === "user" && "-scale-x-100",
							!stream && "invisible",
						)}
					/>
					{!stream && (
						<p className="absolute px-4 text-center text-muted-foreground text-sm">
							{failure
								? t(
										"widgetCameraFailed",
										"The camera could not be started. Check that Flow-Like may use it.",
									)
								: t("startingCamera", "Starting camera…")}
						</p>
					)}
				</div>
				<DialogFooter className="gap-2">
					<Button
						variant="ghost"
						onClick={() => onClose(failure ?? "cancelled")}
					>
						{t("cancel", "Cancel")}
					</Button>
					{cameras > 1 && (
						<Button
							variant="outline"
							disabled={!stream || capturing}
							onClick={() =>
								setFacing((current) =>
									current === "user" ? "environment" : "user",
								)
							}
						>
							<SwitchCameraIcon />
							{t("widgetCameraSwitch", "Switch camera")}
						</Button>
					)}
					<Button
						disabled={!stream || capturing}
						onClick={() => void capture()}
					>
						<CameraIcon />
						{t("takePhoto", "Take photo")}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
}
