//! Each part trait implemented for `Arc<T>`, as std implements `Read` for `Arc<File>`: one object
//! of a shell's or a device's may fill several parts, or be kept by its maker too, each part its
//! own `Box::new(Arc::clone(&object))`, with no handle type per part.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::*;

impl<T: ViewPlacement + ?Sized> ViewPlacement for Arc<T> {
    fn view_requested(&self, program: &AppInstance, request: ViewRequest) -> Result<(), ViewError> {
        (**self).view_requested(program, request)
    }
}

impl<T: VsyncWaiter + ?Sized> VsyncWaiter for Arc<T> {
    fn next_vsync(&self, screen: ScreenId, on_refresh: OnRefresh) {
        (**self).next_vsync(screen, on_refresh)
    }
}

impl<T: ShellCompositor + ?Sized> ShellCompositor for Arc<T> {
    fn make_layer(&self, opaque: bool) -> Arc<dyn ShellCompositionLayer> {
        (**self).make_layer(opaque)
    }

    fn accepted_buffers(&self) -> AcceptedBuffers {
        (**self).accepted_buffers()
    }
}

impl<T: ShellMenuBar + ?Sized> ShellMenuBar for Arc<T> {
    fn set(&self, program: &AppInstance, entries: &[MenuEntry]) {
        (**self).set(program, entries)
    }
}

impl<T: ShellContextMenus + ?Sized> ShellContextMenus for Arc<T> {
    fn show(
        &self,
        program: &AppInstance,
        view: ViewId,
        x: f64,
        y: f64,
        entries: &[MenuEntry],
    ) -> MenuChosenFuture {
        (**self).show(program, view, x, y, entries)
    }
}

impl<T: ShellTrayIcons + ?Sized> ShellTrayIcons for Arc<T> {
    fn add(
        &self,
        program: &AppInstance,
        image: &Image,
        tooltip: Option<&str>,
        reports: TrayIconReports,
    ) -> TrayIconAddFuture {
        (**self).add(program, image, tooltip, reports)
    }
}

impl<T: ShellFileDialogs + ?Sized> ShellFileDialogs for Arc<T> {
    fn open_file(
        &self,
        program: &AppInstance,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> FileDialogFuture<Option<PathBuf>> {
        (**self).open_file(program, parent, options)
    }

    fn open_files(
        &self,
        program: &AppInstance,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> FileDialogFuture<Vec<PathBuf>> {
        (**self).open_files(program, parent, options)
    }

    fn open_folder(
        &self,
        program: &AppInstance,
        parent: Option<ViewId>,
        options: FolderOptions,
    ) -> FileDialogFuture<Option<PathBuf>> {
        (**self).open_folder(program, parent, options)
    }

    fn save_file(
        &self,
        program: &AppInstance,
        parent: Option<ViewId>,
        options: SaveOptions,
    ) -> FileDialogFuture<Option<PathBuf>> {
        (**self).save_file(program, parent, options)
    }
}

impl<T: ShellAudioOutputPicker + ?Sized> ShellAudioOutputPicker for Arc<T> {
    fn pick(&self, program: &AppInstance, outputs: Vec<AudioOutput>) -> AudioOutputPickedFuture {
        (**self).pick(program, outputs)
    }
}

impl<T: ShellMachinePicker + ?Sized> ShellMachinePicker for Arc<T> {
    fn pick(&self, program: &AppInstance, machines: Vec<MachineChoice>) -> MachinePickedFuture {
        (**self).pick(program, machines)
    }
}

impl<T: ShellRecordingIndicator + ?Sized> ShellRecordingIndicator for Arc<T> {
    fn recording_changed(&self, program: &AppInstance, device: RecordingDevice, recording: bool) {
        (**self).recording_changed(program, device, recording)
    }
}

impl<T: ShellNotifications + ?Sized> ShellNotifications for Arc<T> {
    fn post(&self, program: &AppInstance, notification: &Notification) -> NotificationFuture {
        (**self).post(program, notification)
    }

    fn remove(&self, program: &AppInstance, id: &str) {
        (**self).remove(program, id)
    }

    fn offers_replies(&self) -> bool {
        (**self).offers_replies()
    }

    fn scheduling(&self) -> Option<&dyn ShellNotificationScheduling> {
        (**self).scheduling()
    }
}

impl<T: ShellSystemPermissions + ?Sized> ShellSystemPermissions for Arc<T> {
    fn state(
        &self,
        permission: SystemPermission<'_>,
        program: &AppInstance,
    ) -> SystemPermissionState {
        (**self).state(permission, program)
    }

    fn request(
        &self,
        permission: SystemPermission<'_>,
        program: &AppInstance,
    ) -> SystemPermissionFuture {
        (**self).request(permission, program)
    }
}

impl<T: DeviceClipboard + ?Sized> DeviceClipboard for Arc<T> {
    fn items(&self) -> ClipboardItemsFuture {
        (**self).items()
    }

    fn write(&self, items: Vec<CopiedItem>, options: CopyOptions) -> ClipboardWriteFuture {
        (**self).write(items, options)
    }

    fn changed(&self) -> ClipboardChangeFuture {
        (**self).changed()
    }
}

impl<T: DeviceOpener + ?Sized> DeviceOpener for Arc<T> {
    fn open_link(&self, program: &AppInstance, link: &str) -> OpenFuture {
        (**self).open_link(program, link)
    }

    fn open_file(&self, program: &AppInstance, path: &Path) -> OpenFuture {
        (**self).open_file(program, path)
    }

    fn reveal_file(&self, program: &AppInstance, path: &Path) -> OpenFuture {
        (**self).reveal_file(program, path)
    }
}

impl<T: DeviceMediaPlayers + ?Sized> DeviceMediaPlayers for Arc<T> {
    fn open(
        &self,
        program: &AppInstance,
        url: &str,
        reports: MediaPlayerReports,
    ) -> Box<dyn DeviceMediaPlayer> {
        (**self).open(program, url, reports)
    }
}

impl<T: DeviceMediaAssets + ?Sized> DeviceMediaAssets for Arc<T> {
    fn open(&self, program: &AppInstance, url: &str) -> Box<dyn DeviceMediaAsset> {
        (**self).open(program, url)
    }
}

impl<T: DeviceImageCodecs + ?Sized> DeviceImageCodecs for Arc<T> {
    fn decoded_formats(&self) -> Vec<String> {
        (**self).decoded_formats()
    }

    fn encoded_formats(&self) -> Vec<String> {
        (**self).encoded_formats()
    }

    fn open(&self, program: &AppInstance, data: Vec<u8>) -> ImageFuture<OpenedImage> {
        (**self).open(program, data)
    }

    fn open_file(&self, program: &AppInstance, path: &Path) -> ImageFuture<OpenedImage> {
        (**self).open_file(program, path)
    }

    fn encode_pixels(
        &self,
        pixels: PixelBuffer,
        format: &str,
        quality: Option<f32>,
    ) -> ImageFuture<Vec<u8>> {
        (**self).encode_pixels(pixels, format, quality)
    }

    fn hardware_image_codecs(&self) -> Option<Arc<dyn DeviceHardwareImageCodecs>> {
        (**self).hardware_image_codecs()
    }
}

impl<T: DeviceVideoFrameReaders + ?Sized> DeviceVideoFrameReaders for Arc<T> {
    fn make_reader(&self) -> Arc<dyn DeviceVideoFrameReader> {
        (**self).make_reader()
    }
}

impl<T: DeviceGpus + ?Sized> DeviceGpus for Arc<T> {
    fn video_decoders(&self, gpu: Option<GpuId>) -> Option<Arc<dyn DeviceVideoDecoders>> {
        (**self).video_decoders(gpu)
    }
}

impl<T: DeviceCameras + ?Sized> DeviceCameras for Arc<T> {
    fn list(&self) -> CameraListFuture {
        (**self).list()
    }

    fn changed(&self) -> CameraChangeFuture {
        (**self).changed()
    }

    fn open(&self, program: &AppInstance, id: &str) -> CameraOpenFuture {
        (**self).open(program, id)
    }
}
