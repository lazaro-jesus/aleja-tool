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
// Las 6 marcas tienen PNG embebido (Samsung, MediaTek,
// Qualcomm, Unisoc, Xiaomi, Android). El de Unisoc lo diseñó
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
    Android,
}

impl Brand {
    /// Todas las marcas, en el orden de la Portada.
    pub const ALL: [Brand; 6] = [
        Brand::Samsung,
        Brand::MediaTek,
        Brand::Qualcomm,
        Brand::Unisoc,
        Brand::Xiaomi,
        Brand::Android,
    ];

    /// Destino de navegación de la marca en la barra lateral.
    pub fn destination(self) -> NavDestination {
        match self {
            Brand::Samsung => NavDestination::Samsung,
            Brand::MediaTek => NavDestination::Mtk,
            Brand::Qualcomm => NavDestination::QualcommEdl,
            Brand::Unisoc => NavDestination::Spreadtrum,
            Brand::Xiaomi => NavDestination::Xiaomi,
            Brand::Android => NavDestination::AdbFastboot,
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
            Brand::Android => "Android",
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
            Brand::Android => Some(logos_data::ANDROID_PNG),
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
            // Verde Android (el lockup va todo en este color).
            Brand::Android => egui::Color32::from_rgb(61, 220, 132),
        }
    }
}

/// Tamaño único de los botones de marca: todos miden lo
/// mismo (160×40) en la barra lateral y en la tarjeta de
/// Marcas, sea cual sea la proporción del logo. El logo se
/// encaja dentro conservando su proporción (ver fit_inside).
pub const BRAND_BUTTON_SIZE: egui::Vec2 = egui::Vec2::new(160.0, 40.0);

/// Rectángulo del logo dentro de un botón de marca: el logo
/// encajado con el margen del botón (10 px a los lados, 5 px
/// arriba/abajo) y centrado en el botón. Los límites salen
/// del rect del botón, así el mismo cálculo vale para el
/// 160×40 de la Portada y para el ancho completo de la
/// barra lateral. Geometría pura, para poder probarla sin GUI.
pub fn brand_image_rect(texture_size: egui::Vec2, button_rect: egui::Rect) -> egui::Rect {
    let bounds = egui::vec2((button_rect.width() - 20.0).max(0.0), 30.0);
    let fitted = fit_inside(texture_size, bounds);
    egui::Rect::from_center_size(button_rect.center(), fitted)
}

/// Encaja un contenido (ancho, alto) dentro de unos límites
/// conservando su proporción: el lado mayor toca el límite
/// y el otro se reduce. Sin división por cero: un contenido
/// sin tamaño devuelve los límites tal cual.
pub fn fit_inside(content: egui::Vec2, bounds: egui::Vec2) -> egui::Vec2 {
    if content.x <= 0.0 || content.y <= 0.0 || bounds.x <= 0.0 || bounds.y <= 0.0 {
        return bounds;
    }
    let scale = (bounds.x / content.x).min(bounds.y / content.y);
    egui::vec2(content.x * scale, content.y * scale)
}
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

    /// Botón de marca: EL LOGO ES EL BOTÓN (la imagen misma,
    /// sin etiqueta al lado). El tamaño lo pone el llamador:
    /// 160×40 en la Portada (BRAND_BUTTON_SIZE) y el ancho
    /// completo de la barra lateral en el sidebar (para que
    /// llegue al margen derecho, como la fila de Portada).
    /// El logo se encaja dentro con un pequeño margen,
    /// conservando su proporción. Si el logo no decodifica,
    /// botón de texto con el nombre, al mismo tamaño. El
    /// texto de hover lo pone el llamador.
    ///
    /// El Button de egui dimensiona el botón según su
    /// contenido (la imagen + el padding), así que con
    /// add_sized los botones salían de distinto tamaño
    /// según el logo: en la captura de Lachi, 143-172 px
    /// de ancho y 36-40 de alto (Android el más ancho,
    /// Xiaomi el más estrecho). Por eso aquí se reserva
    /// el rect exacto con allocate_exact_size y se pinta
    /// el botón a mano (marco con los visuales del botón
    /// real, para que hover y seleccionado se vean igual
    /// que en los demás botones): todos miden lo mismo
    /// siempre, en la barra lateral y en la Portada.
    pub fn brand_button(
        &mut self,
        ui: &mut egui::Ui,
        brand: Brand,
        selected: bool,
        size: egui::Vec2,
    ) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        if ui.is_rect_visible(rect) {
            let visuals = ui.style().interact_selectable(&response, selected);
            ui.painter().rect(
                rect,
                visuals.corner_radius,
                visuals.bg_fill,
                visuals.bg_stroke,
                egui::StrokeKind::Inside,
            );
            if let Some(texture) = self.brand_texture(ui.ctx(), brand) {
                let image_rect = brand_image_rect(texture.size_vec2(), rect);
                ui.painter().image(
                    texture.id(),
                    image_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            } else {
                // Fallback: nombre de la marca centrado.
                let font = egui::TextStyle::Button.resolve(ui.style());
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    brand.name(),
                    font,
                    visuals.text_color(),
                );
            }
        }
        response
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

    #[test]
    fn fit_inside_keeps_aspect_ratio() {
        let bounds = egui::vec2(160.0, 40.0);
        // Ancho: toca el límite de ancho.
        assert_eq!(
            fit_inside(egui::vec2(200.0, 50.0), bounds),
            egui::vec2(160.0, 40.0)
        );
        // Alto: toca el límite de alto.
        assert_eq!(
            fit_inside(egui::vec2(50.0, 200.0), bounds),
            egui::vec2(10.0, 40.0)
        );
        // Cuadrado: cabe por alto.
        assert_eq!(
            fit_inside(egui::vec2(100.0, 100.0), bounds),
            egui::vec2(40.0, 40.0)
        );
        // Sin tamaño: devuelve los límites.
        assert_eq!(fit_inside(egui::vec2(0.0, 0.0), bounds), bounds);
    }

    #[test]
    fn brand_button_size_is_the_same_for_every_brand() {
        // Todos los botones de marca miden lo mismo: si un
        // día cambia el tamaño, cambia en un solo sitio.
        assert_eq!(BRAND_BUTTON_SIZE, egui::vec2(160.0, 40.0));
    }

    #[test]
    fn brand_image_rect_stays_inside_the_button() {
        // El logo de cada marca, encajado y centrado, cabe
        // dentro del botón con margen por todos los lados:
        // el botón mide 160×40 y el logo como mucho 140×30,
        // así que el margen mínimo es 5 px (arriba/abajo).
        // Es la regresión de la captura de Lachi, donde
        // los botones salían de 143-172 px de ancho y
        // 36-40 de alto según el logo. Lo mismo vale para
        // el botón ancho del sidebar: con 185×40 el logo
        // cabe en 165×30 y el margen mínimo sigue siendo
        // 5 px.
        for (width, height) in [(160.0, 40.0), (185.0, 40.0)] {
            let button =
                egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, height));
            for brand in Brand::ALL {
                let bytes = brand.png_bytes().unwrap_or_else(|| {
                    panic!("la marca {} no tiene PNG embebido", brand.name())
                });
                let image = decode_logo(bytes)
                    .unwrap_or_else(|| panic!("el logo de {} no decodifica", brand.name()));
                let texture_size = egui::vec2(image.width() as f32, image.height() as f32);
                let image_rect = brand_image_rect(texture_size, button);
                assert_eq!(
                    image_rect.center(),
                    button.center(),
                    "el logo de {} no queda centrado en {width}x{height}",
                    brand.name()
                );
                assert!(
                    button.shrink(4.0).contains_rect(image_rect),
                    "el logo de {} toca el borde del botón {width}x{height}: {image_rect:?}",
                    brand.name()
                );
            }
        }
    }
}
