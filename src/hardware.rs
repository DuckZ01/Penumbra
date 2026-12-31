use std::fs;

/// Physical notch specifications in native panel pixels for Apple Silicon MacBooks.
#[derive(Debug, Clone)]
pub struct HardwareProfile {
    pub model_name: String,
    pub is_notched_macbook: bool,
    /// Native physical width of the notch cutout in pixels.
    pub phys_notch_width: i32,
    /// Native physical height of the notch cutout in pixels.
    pub phys_notch_height: i32,
    /// Native panel height when the notch area is exposed (e.g. 1664 on 13" Air).
    pub expected_full_height: i32,
}

/// Resolved logical geometry (in GTK logical pixels) for the active monitor.
#[derive(Debug, Clone, Copy)]
pub struct NotchGeometry {
    pub width: i32,
    pub height: i32,
    pub top_offset: i32,
    /// True when the compositor exposes the physical notch strip at y=0.
    pub flush_with_notch: bool,
}

impl HardwareProfile {
    pub fn detect() -> Self {
        let raw_model = fs::read_to_string("/sys/firmware/devicetree/base/model")
            .unwrap_or_else(|_| "Unknown Linux Machine".to_string());
        let model = raw_model.trim_matches(char::from(0)).trim().to_string();
        let lower = model.to_lowercase();

        if lower.contains("macbook air") && lower.contains("13-inch") {
            // M2 / M3 / M4 MacBook Air 13" (2560x1664)
            Self {
                model_name: model,
                is_notched_macbook: true,
                phys_notch_width: 320,
                phys_notch_height: 58,
                expected_full_height: 1664,
            }
        } else if lower.contains("macbook air") && lower.contains("15-inch") {
            // M2 / M3 / M4 MacBook Air 15" (2880x1864)
            Self {
                model_name: model,
                is_notched_macbook: true,
                phys_notch_width: 320,
                phys_notch_height: 58,
                expected_full_height: 1864,
            }
        } else if lower.contains("macbook pro") && lower.contains("14-inch") {
            // M1 / M2 / M3 / M4 MacBook Pro 14" (3024x1964, 74px tall notch)
            Self {
                model_name: model,
                is_notched_macbook: true,
                phys_notch_width: 376,
                phys_notch_height: 74,
                expected_full_height: 1964,
            }
        } else if lower.contains("macbook pro") && lower.contains("16-inch") {
            // M1 / M2 / M3 / M4 MacBook Pro 16" (3456x2234, 74px tall notch)
            Self {
                model_name: model,
                is_notched_macbook: true,
                phys_notch_width: 376,
                phys_notch_height: 74,
                expected_full_height: 2234,
            }
        } else {
            // Non-notched MacBook or other Linux laptop: floating pill defaults
            Self {
                model_name: model,
                is_notched_macbook: false,
                phys_notch_width: 190,
                phys_notch_height: 36,
                expected_full_height: 0,
            }
        }
    }

    pub fn resolve_geometry(&self, scale: f64, logical_screen_height: i32) -> NotchGeometry {
        let scale = if scale > 0.1 { scale } else { 1.0 };

        if !self.is_notched_macbook {
            return NotchGeometry {
                width: self.phys_notch_width,
                height: self.phys_notch_height,
                top_offset: 6,
                flush_with_notch: false,
            };
        }

        let width = (self.phys_notch_width as f64 / scale).round() as i32;
        let height = (self.phys_notch_height as f64 / scale).round() as i32;

        // Check if the display's physical height includes the notch area.
        let phys_height = (logical_screen_height as f64 * scale).round() as i32;
        let flush_with_notch = (phys_height - self.expected_full_height).abs() <= 16;

        NotchGeometry {
            width: width.max(120),
            height: height.max(28),
            top_offset: if flush_with_notch { 0 } else { 4 },
            flush_with_notch,
        }
    }
}
