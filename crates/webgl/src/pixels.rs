use super::{Context, Error};

impl Context {
    /// RGBA/UNSIGNED_BYTE with the default PACK_ALIGNMENT.
    pub fn read_pixels(
        &self,
        x: i32,
        y: i32,
        width: usize,
        height: usize,
        dst: &mut [u8],
    ) -> Result<(), Error> {
        if self.color.bytes.is_empty() {
            return Err(Error::InvalidOperation);
        }
        if width == 0 || height == 0 {
            return Ok(());
        }
        let size = width.checked_mul(height).and_then(|n| n.checked_mul(4)).ok_or(Error::InvalidValue)?;
        let out = dst.get_mut(..size).ok_or(Error::InvalidOperation)?;
        out.fill(0);
        let left = x.unsigned_abs() as usize * usize::from(x < 0);
        let bottom = y.unsigned_abs() as usize * usize::from(y < 0);
        let sx = x.max(0) as usize;
        let sy = y.max(0) as usize;
        let cols = width.saturating_sub(left).min(self.width.saturating_sub(sx));
        if cols == 0 {
            return Ok(());
        }
        let rows = height.saturating_sub(bottom).min(self.height.saturating_sub(sy));
        for i in 0..rows {
            let start = ((sy + i) * self.width + sx) * 4;
            let offset = ((bottom + i) * width + left) * 4;
            out[offset..offset + cols * 4].copy_from_slice(&self.color.bytes[start..start + cols * 4]);
        }
        Ok(())
    }
}

#[test]
fn clipped_readback() {
    let mut gl = Context::new(&Default::default(), 2, 1, Default::default()).unwrap();
    gl.clear([1, 2, 3, 4]);
    let mut dst = [9; 17];
    assert!(gl.read_pixels(0, 0, 2, 3, &mut dst).is_err());
    assert_eq!(dst, [9; 17]);
    gl.read_pixels(-1, -1, 2, 2, &mut dst).unwrap();
    assert_eq!(&dst[..12], &[0; 12]);
    assert_eq!(&dst[12..], &[1, 2, 3, 4, 9]);
    gl.read_pixels(i32::MIN, i32::MAX, 2, 2, &mut dst).unwrap();
    assert_eq!(&dst[..16], &[0; 16]);
}
