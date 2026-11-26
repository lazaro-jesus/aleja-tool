// logos.rs — Logos de marca para la GUI.
//
// Los PNG van embebidos en logos_data.rs (fichero generado;
// el conector de GitHub no sube binarios, así que no pueden
// viajar como ficheros). Se decodifican con el crate `image`
// (solo PNG) y se cachean como TextureHandle por marca y
// tema. La carga es perezosa: nada se decodifica al arrancar,
// solo al pintar la primera fila que usa el logo; los bytes
// ya están en memoria y la decodificación es barata.
//
// Las 5 marcas tienen PNG embebido (Samsung, MediaTek,
// Qualcomm, Unisoc, Xiaomi). El de Unisoc lo diseñó
// Gemini aparte (no hay un PNG limpio en la web) y se
// limpió a transparente a mano. Si un logo falla al
// decodificar, el módulo muestra una insignia de texto
// con el nombre de la marca en su color corporativo
// (el fallback, no el diseño principal).

use eframe::egui;

use super::app::{GuiApp, NavDestination};
use super::logos_data;

/// Anchura máxima a la que se decodifica un logo (los PNG
/// embebidos tienen como mucho 960 px; en la interfaz se
/// muestran a 100-160 px, así que 512 px sobra y acota la
/// textura).
const MAX_LOGO_DIMENSION: u32 = 512;

/// Marcas con logo en la interfaz.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Brand {
    Samsung,
    MediaTek,
    Qualcomm,
    Unisoc,
    Xiaomi,
}

impl Brand {
    /// Todas las marcas, en el orden de la Portada.
    pub const ALL: [Brand; 5] = [
        Brand::Samsung,
        Brand::MediaTek,
        Brand::Qualcomm,
        Brand::Unisoc,
        Brand::Xiaomi,
    ];

    /// Destino de navegación de la marca en la barra lateral.
    pub fn destination(self) -> NavDestination {
        match self {
            Brand::Samsung => NavDestination::Samsung,
            Brand::MediaTek => NavDestination::Mtk,
            Brand::Qualcomm => NavDestination::QualcommEdl,
            Brand::Unisoc => NavDestination::Spreadtrum,
            Brand::Xiaomi => NavDestination::Xiaomi,
        }
    }

    /// Nombre de la marca (etiqueta y nombre de textura).
    pub fn name(self) -> &'static str {
        match self {
            Brand::Samsung => "Samsung",
            Brand::MediaTek => "MediaTek",
            Brand::Qualcomm => "Qualcomm",
            Brand::Unisoc => "Unisoc",
            Brand::Xiaomi => "Xiaomi",
        }
    }

    /// Bytes PNG embebidos del logo de la marca.
    pub fn png_bytes(self) -> Option<&'static [u8]> {
        match self {
            Brand::Samsung => Some(logos_data::SAMSUNG_PNG),
            Brand::MediaTek => Some(logos_data::MEDIATEK_PNG),
            Brand::Qualcomm => Some(logos_data::QUALCOMM_PNG),
            Brand::Unisoc => Some(logos_data::UNISOC_PNG),
            Brand::Xiaomi => Some(logos_data::XIAOMI_PNG),
        }
    }

    /// Color corporativo, para la insignia de texto cuando
    /// el logo no decodifica.
    pub fn color(self) -> egui::Color32 {
        match self {
            // Azul Samsung (dato de Lachi).
            Brand::Samsung => egui::Color32::from_rgb(0x14, 0x28, 0xA0),
            Brand::MediaTek => egui::Color32::from_rgb(234, 103, 31),
            Brand::Qualcomm => egui::Color32::from_rgb(50, 83, 220),
            Brand::Unisoc => egui::Color32::from_rgb(129, 44, 125),
            Brand::Xiaomi => egui::Color32::from_rgb(255, 105, 0),
        }
    }
}

/// Decodifica un PNG embebido a ColorImage, con tope de
/// tamaño. Los colores no se tocan: los logos embebidos son
/// a color sobre transparente y se leen igual en modo claro
/// y en modo oscuro (el Samsung es azul #1428A0, no negro).
fn decode_logo(bytes: &[u8]) -> Option<egui::ColorImage> {
    let image = image::load_from_memory(bytes).ok()?;
    let image = if image.width() > MAX_LOGO_DIMENSION || image.height() > MAX_LOGO_DIMENSION {
        image.thumbnail(MAX_LOGO_DIMENSION, MAX_LOGO_DIMENSION)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        rgba.as_raw(),
    ))
}

impl GuiApp {
    /// Textura del logo de una marca, en caché por marca y
    /// tema. La primera llamada decodifica el PNG embebido;
    /// si falla, se guarda None y las siguientes llamadas
    /// devuelven la insignia de texto sin reintentar.
    /// Nunca entra en pánico.
    pub fn brand_texture(
        &mut self,
        ctx: &egui::Context,
        brand: Brand,
    ) -> Option<egui::TextureHandle> {
        let key = (brand, self.theme);
        if let Some(cached) = self.logos.get(&key) {
            return cached.clone();
        }
        let texture = brand
            .png_bytes()
            .and_then(decode_logo)
            .map(|image| ctx.load_texture(brand.name(), image, egui::TextureOptions::default()));
        self.logos.insert(key, texture.clone());
        texture
    }

    /// Dibuja el logo de una marca a la altura dada
    /// (conservando su proporción) o, si no decodifica, la
    /// insignia de texto con su color corporativo.
    pub fn brand_mark(&mut self, ui: &mut egui::Ui, brand: Brand, height: f32) {
        if let Some(texture) = self.brand_texture(ui.ctx(), brand) {
            let size = texture.size_vec2();
            if size.y > 0.0 {
                let width = height * size.x / size.y;
                ui.add(
                    egui::Image::new(egui::load::SizedTexture::from_handle(&texture))
                        .fit_to_exact_size(egui::vec2(width, height)),
                );
                return;
            }
        }
        brand_badge(ui, brand);
    }

    /// Encabezado de panel con el logo de la marca a la
    /// izquierda y el título a la derecha. Solo presentación:
    /// no cambia nada funcional del panel.
    pub fn brand_header(&mut self, ui: &mut egui::Ui, brand: Brand, title: &str) {
        ui.horizontal(|ui| {
            self.brand_mark(ui, brand, 28.0);
            ui.heading(title);
        });
    }
}

/// Insignia de texto con el nombre de la marca sobre su
/// color corporativo: el fallback cuando el logo no
/// decodifica. El chip con fondo de color se lee igual en
/// modo claro y en modo oscuro.
fn brand_badge(ui: &mut egui::Ui, brand: Brand) {
    egui::Frame::NONE
        .fill(brand.color())
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.colored_label(
                egui::Color32::WHITE,
                egui::RichText::new(brand.name()).strong(),
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_embedded_logo_decodes() {
        for brand in Brand::ALL {
            let bytes = brand.png_bytes().unwrap_or_else(|| {
                panic!("la marca {} no tiene PNG embebido", brand.name())
            });
            let image = decode_logo(bytes);
            assert!(
                image.is_some(),
                "el logo de {} no decodifica",
                brand.name()
            );
            let image = image.unwrap_or_else(egui::ColorImage::example);
            assert!(image.width() > 0 && image.height() > 0);
            // Ningún logo embebido es una imagen enana
            // ni gigante: se muestran a 100-160 px de
            // ancho (MediaTek se reduce a 512 px).
            assert!(image.width() >= 100 && image.width() <= 960);
        }
    }

    #[test]
    fn decode_preserves_pixel_colors() {
        // Los logos son a color y se leen igual en los dos
        // temas: la decodificación no altera ningún canal.
        let bytes = {
            let mut buf = Vec::new();
            {
                use image::ImageEncoder;
                let pixels = [255u8, 0, 0, 255, 0, 0, 255, 128];
                let encoder = image::codecs::png::PngEncoder::new(&mut buf);
                encoder
                    .write_image(&pixels, 2, 1, image::ExtendedColorType::Rgba8)
                    .unwrap();
            }
            buf
        };
        let image = decode_logo(&bytes).unwrap_or_else(egui::ColorImage::example);
        assert_eq!(image.pixels[0], egui::Color32::from_rgb(255, 0, 0));
        assert_eq!(
            image.pixels[1],
            egui::Color32::from_rgba_unmultiplied(0, 0, 255, 128)
        );
    }

    #[test]
    fn corrupt_logo_bytes_decode_to_none() {
        assert!(decode_logo(b"esto no es un png").is_none());
        assert!(decode_logo(&[]).is_none());
    }

    #[test]
    fn brand_colors_are_distinct() {
        let mut colors = Brand::ALL
            .iter()
            .map(|brand| brand.color())
            .collect::<Vec<_>>();
        colors.sort_by_key(|color| color.to_hex());
        colors.dedup();
        assert_eq!(colors.len(), Brand::ALL.len());
    }
}
