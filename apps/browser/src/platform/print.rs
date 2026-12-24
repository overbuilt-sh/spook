//! The dialog for printing of macOS, which has a preview.

use super::title_bar::ns_window;
use objc2::rc::Retained;
use objc2::{AllocAnyThread, MainThreadMarker};
use objc2_app_kit::{NSPrintInfo, NSPrintOperation};
use objc2_foundation::{NSCopying, NSData};
use objc2_pdf_kit::{PDFDocument, PDFPrintScalingMode};
use winit::window::Window;

/// Asks the user how to print a PDF file. Returns false if that is not possible.
#[allow(unsafe_code)]
pub fn print(window: &Window, file: &[u8]) -> bool {
    let (Some(window), Some(operation)) = (ns_window(window), operation(file)) else { return false };
    // SAFETY: Nobody is told about the end, so there is nothing that has to
    // have the right type.
    unsafe {
        operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
            &window,
            None,
            None,
            std::ptr::null_mut(),
        );
    }
    true
}

#[allow(unsafe_code)]
fn operation(file: &[u8]) -> Option<Retained<NSPrintOperation>> {
    let main = MainThreadMarker::new()?;
    // What the user chooses is not for all pages to come.
    let info = NSPrintInfo::sharedPrintInfo().copy();
    // The pages have margins of their own.
    info.setTopMargin(0.0);
    info.setBottomMargin(0.0);
    info.setLeftMargin(0.0);
    info.setRightMargin(0.0);
    // SAFETY: These have no other conditions than the main thread.
    unsafe {
        let document = PDFDocument::initWithData(PDFDocument::alloc(), &NSData::with_bytes(file))?;
        let scaling = PDFPrintScalingMode::PageScaleDownToFit;
        document.printOperationForPrintInfo_scalingMode_autoRotate(Some(&info), scaling, true, main)
    }
}
