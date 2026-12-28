// SPDX-License-Identifier: AGPL-3.0-only

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ClientRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl ClientRect {
    pub(super) fn new(x: i32, y: i32, width: i32, height: i32) -> Option<Self> {
        (width >= 0 && height >= 0).then_some(Self {
            left: x,
            top: y,
            right: x.checked_add(width)?,
            bottom: y.checked_add(height)?,
        })
    }

    pub(super) fn size(self) -> (i32, i32) {
        (self.right - self.left, self.bottom - self.top)
    }

    pub(super) fn intersect(self, other: Self) -> Option<Self> {
        let clip = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (clip.left < clip.right && clip.top < clip.bottom).then_some(clip)
    }

    pub(super) fn pixels(self, visible: Self) -> impl Iterator<Item = (u32, u32, usize)> {
        let stride = self.size().0 as usize * 4;
        (visible.top..visible.bottom).flat_map(move |y| {
            (visible.left..visible.right).map(move |x| {
                let offset = (y - self.top) as usize * stride + (x - self.left) as usize * 4;
                (x as u32, y as u32, offset)
            })
        })
    }
}

pub(super) struct SourceBudget {
    remaining_pixels: usize,
}

impl Default for SourceBudget {
    fn default() -> Self {
        Self {
            remaining_pixels: 4 * 1024 * 1024,
        }
    }
}

impl SourceBudget {
    pub(super) fn reserve(&mut self, client: ClientRect) -> Option<usize> {
        let (width, height) = client.size();
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return None;
        }
        let pixels = width as usize * height as usize;
        self.remaining_pixels = self.remaining_pixels.checked_sub(pixels)?;
        Some(pixels * 4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_preview_clips_nested_clients_before_compositing() {
        let root = ClientRect::new(0, 0, 8, 8).unwrap();
        let parent = ClientRect::new(-1, 3, 6, 3).unwrap();
        let child = ClientRect::new(3, 2, 6, 3).unwrap();
        let visible = root.intersect(parent).unwrap().intersect(child).unwrap();
        assert_eq!(
            child.pixels(visible).collect::<Vec<_>>(),
            [(3, 3, 24), (4, 3, 28), (3, 4, 48), (4, 4, 52)]
        );
        assert!(
            root.intersect(ClientRect::new(8, 0, 1, 1).unwrap())
                .is_none()
        );
        assert!(ClientRect::new(i32::MAX, 0, 2, 1).is_none());
        let hidden = ClientRect::new(0, 0, 0, 0).unwrap();
        assert!(root.intersect(hidden).is_none());
        assert!(SourceBudget::default().reserve(hidden).is_none());
    }

    #[test]
    fn windows_preview_budget_charges_full_clients_before_painting() {
        let mut budget = SourceBudget::default();
        let window = ClientRect::new(0, 0, 2048, 1024).unwrap();
        assert_eq!(budget.reserve(window), Some(8 * 1024 * 1024));
        assert_eq!(budget.reserve(window), Some(8 * 1024 * 1024));
        assert!(
            budget
                .reserve(ClientRect::new(0, 0, 1, 1).unwrap())
                .is_none()
        );
        assert!(
            SourceBudget::default()
                .reserve(ClientRect::new(0, 0, 4097, 1).unwrap())
                .is_none()
        );
    }
}
