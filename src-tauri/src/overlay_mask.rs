//! Единая маска попадания и отрисовки оверлея.
//!
//! Проблема v1.4.1: при наклоне спрайта свыше 4° оконный регион заменялся широким
//! прямоугольником, а нативный hit-test продолжал считать неповёрнутую рамку —
//! прозрачные точки внутри рамки перехватывали клики к фону, выступившая за рамку
//! часть персонажа теряла клик.
//!
//! Решение: одна маска на обе цели — альфа-силуэт (или прямоугольник обрезки),
//! повёрнутый вместе со спрайтом. Точка окна принадлежит спрайту, если её ОБРАТНЫЙ
//! поворот вокруг центра вращения (CSS transform-origin 50% 15%) попадает в
//! неповёрнутый силуэт. Из одной геометрии строятся:
//!  - прямоугольники оконного региона (SetWindowRgn) — с запасом под тень,
//!  - hit-test прямоугольники (WM_NCHITTEST и WS_EX_TRANSPARENT-watcher) — без него.
//!
//! Все функции чистые и не зависят от оконной системы — геометрия покрыта тестами.

/// Шаг сетки сэмплирования маски в logical px. Достаточно мелкий, чтобы край
/// повёрнутого силуэта повторялся без заметных ступенек, и достаточно крупный,
/// чтобы число прямоугольников оставалось в бюджете HRGN.
pub const MASK_GRID: f64 = 2.0;

/// Расширение силуэта в logical px. Гарантирует покрытие: ячейка сетки попадает
/// в маску, если её центр лежит в силуэте, расширенном на `MASK_MARGIN`, а любая
/// точка ячейки отстоит от центра не более чем на grid·√2/2 ≈ 1.42 < 2.0 —
/// поэтому замаскированная область накрывает весь видимый спрайт без обрезки.
pub const MASK_MARGIN: f64 = 2.0;

/// Шаг квантования угла для кэша: маска пересобирается, когда угол переходит
/// границу корзины, а не на каждый градус раскачки.
pub const ANGLE_BUCKET_DEG: f64 = 2.0;

/// Бюджет прямоугольников одной маски (как в v1.4.1: ~220 HRGN на регион).
/// При превышении сетка огрубляется вдвое, пока бюджет не соблюдён.
pub const MASK_RECT_BUDGET: usize = 220;

/// Начальный шаг огрубления сетки запрещён ниже этого (защита от бесконечного цикла).
const GRID_MIN: f64 = 0.5;
const GRID_MAX: f64 = 64.0;

/// Силуэт спрайта в нормализованных координатах картинки 0..1.
///
/// Заполняется оверлеем по замеру альфы: `runs` — непрозрачные прогоны по строкам
/// выборки (растровые эмоции), `rect` — прямоугольник хитбокса (пользовательская
/// обрезка из хаба или SVG-фолбэк), который перекрывает `runs`.
#[derive(Clone, Debug, PartialEq)]
pub struct Silhouette {
    /// Прямоугольник показа картинки в logical px от левого верха окна
    /// (object-fit: contain): [x, y, w, h].
    pub display: [f64; 4],
    /// Размер выборки альфы в пикселях исходной картинки.
    pub sample_w: u32,
    pub sample_h: u32,
    /// Непрозрачные прогоны по каждой строке выборки, нормализованные 0..1: (начало, конец).
    pub runs: Vec<Vec<(f64, f64)>>,
    /// Прямоугольник хитбокса [l, t, r, b] в нормализованных координатах картинки:
    /// пользовательская обрезка или фолбэк SVG. Если задан — используется вместо runs.
    pub rect: Option<[f64; 4]>,
}

/// Ключ кэша маски: маска пересобирается, только когда изменилась одна из компонент.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaskKey {
    /// Корзина угла (angle_bucket).
    pub angle: i64,
    /// Корзина масштаба (scale_bucket).
    pub scale: i64,
    /// Версия силуэта (меняется на каждой эмоции/обрезке).
    pub silhouette_version: u64,
    /// Версия метрик окна (размер/паддинги спрайта).
    pub metrics_version: u64,
    /// Видима ли лампочка — она входит в маску отдельным прямоугольником.
    pub bulb: bool,
}

/// Повторяет поворот CSS `rotate(θ)`: система координат экранная (y вниз),
/// положительный угол — по часовой стрелке.
pub fn rotate_point(p: (f64, f64), pivot: (f64, f64), angle_deg: f64) -> (f64, f64) {
    let rad = angle_deg.to_radians();
    let (cos, sin) = (rad.cos(), rad.sin());
    let (dx, dy) = (p.0 - pivot.0, p.1 - pivot.1);
    (pivot.0 + dx * cos - dy * sin, pivot.1 + dx * sin + dy * cos)
}

/// Обратный поворот: где точка окна `p` сидела бы на НЕповёрнутом спрайте.
pub fn unrotate_point(p: (f64, f64), pivot: (f64, f64), angle_deg: f64) -> (f64, f64) {
    rotate_point(p, pivot, -angle_deg)
}

/// Корзина угла: маска живёт на корзине, а не на градусе — пересборка не чаще,
/// чем угол пересёк границу корзины.
pub fn angle_bucket(angle_deg: f64, step_deg: f64) -> i64 {
    if step_deg <= 0.0 {
        return 0;
    }
    (angle_deg / step_deg).round() as i64
}

/// Корзина масштаба (1/256 достаточно: дробные DPI меняются заметно больше).
pub fn scale_bucket(scale: f64) -> i64 {
    if !scale.is_finite() || scale <= 0.0 {
        return 0;
    }
    (scale * 256.0).round() as i64
}

/// В покое спрайт стоит прямо: пока угол внутри нулевой корзины, маска строится
/// как для ровно 0° — точные края силуэта без ступенек сетки.
pub fn effective_angle(angle_deg: f64) -> f64 {
    if angle_bucket(angle_deg, ANGLE_BUCKET_DEG) == 0 {
        0.0
    } else {
        angle_deg
    }
}

/// Точка окна в нормализованных координатах картинки (0..1) — без проверки границ.
fn window_to_image_norm(s: &Silhouette, p: (f64, f64)) -> (f64, f64) {
    let (x, y, w, h) = (s.display[0], s.display[1], s.display[2], s.display[3]);
    ((p.0 - x) / w, (p.1 - y) / h)
}

/// Тест точки в нормализованном силуэте, расширенном на (mx, my).
fn contains_norm(s: &Silhouette, nx: f64, ny: f64, mx: f64, my: f64) -> bool {
    if let Some([l, t, r, b]) = s.rect {
        return nx >= l - mx && nx <= r + mx && ny >= t - my && ny <= b + my;
    }
    if s.sample_w == 0 || s.sample_h == 0 || s.runs.is_empty() {
        return false;
    }
    let row0 = (((ny - my) * s.sample_h as f64).floor()).max(0.0) as usize;
    let row1 = (((ny + my) * s.sample_h as f64).floor()).min((s.sample_h - 1) as f64) as usize;
    for row in s.runs.iter().take(row1 + 1).skip(row0) {
        for &(a, b) in row {
            if nx >= a - mx && nx <= b + mx {
                return true;
            }
        }
    }
    false
}

/// Принадлежит ли точка окна `p` спрайту, повёрнутому на `angle_deg` вокруг `pivot`.
/// `margin` расширяет силуэт, чтобы маска не срезала видимые пиксели на краях.
pub fn mask_contains(
    s: &Silhouette,
    p: (f64, f64),
    pivot: (f64, f64),
    angle_deg: f64,
    margin: f64,
) -> bool {
    let (w, h) = (s.display[2], s.display[3]);
    if !(w > 0.0 && h > 0.0) {
        return false;
    }
    let q = unrotate_point(p, pivot, angle_deg);
    let (nx, ny) = window_to_image_norm(s, q);
    let (mx, my) = (margin / w, margin / h);
    if nx < -mx || nx > 1.0 + mx || ny < -my || ny > 1.0 + my {
        return false;
    }
    contains_norm(s, nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0), mx, my)
}

/// Прямоугольники маски в logical px от левого верха окна: повёрнутый силуэт,
/// сэмплированный сеткой `grid` и слитый в горизонтальные прогоны.
///
/// Ячейка занята, если её центр лежит в силуэте, расширенном на `margin`:
/// union прямоугольников накрывает весь видимый спрайт (см. MASK_MARGIN)
/// и не выходит за силуэт дальше, чем на margin + шаг сетки.
pub fn mask_rects(
    s: &Silhouette,
    pivot: (f64, f64),
    angle_deg: f64,
    window: (f64, f64),
    grid: f64,
    margin: f64,
    budget: usize,
) -> Vec<[f64; 4]> {
    let mut grid = grid.max(GRID_MIN);
    loop {
        let rects = sampled_rects(s, pivot, angle_deg, window, grid, margin);
        if rects.len() <= budget || grid >= GRID_MAX {
            return rects;
        }
        grid *= 2.0;
    }
}

fn sampled_rects(
    s: &Silhouette,
    pivot: (f64, f64),
    angle_deg: f64,
    window: (f64, f64),
    grid: f64,
    margin: f64,
) -> Vec<[f64; 4]> {
    let (win_w, win_h) = window;
    if win_w <= 0.0 || win_h <= 0.0 {
        return Vec::new();
    }
    // Область сэмплирования: повёрнутая рамка картинки (обратный поворот действует
    // и на неё — рамка при повороте движется по той же дуге) плюс запас на margin и сетку.
    let (dx0, dy0, dw, dh) = (s.display[0], s.display[1], s.display[2], s.display[3]);
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (px, py) in [
        (dx0, dy0),
        (dx0 + dw, dy0),
        (dx0, dy0 + dh),
        (dx0 + dw, dy0 + dh),
    ] {
        let (rx, ry) = rotate_point((px, py), pivot, angle_deg);
        min_x = min_x.min(rx);
        min_y = min_y.min(ry);
        max_x = max_x.max(rx);
        max_y = max_y.max(ry);
    }
    let slack = margin + grid;
    let x0 = ((min_x - slack) / grid).floor() * grid;
    let y0 = ((min_y - slack) / grid).floor() * grid;
    let x1 = ((max_x + slack) / grid).ceil() * grid;
    let y1 = ((max_y + slack) / grid).ceil() * grid;
    let cols = (((x1 - x0) / grid).ceil().max(0.0)) as usize;
    let rows = (((y1 - y0) / grid).ceil().max(0.0)) as usize;

    let mut rects = Vec::new();
    for iy in 0..rows {
        let cy = y0 + (iy as f64 + 0.5) * grid;
        if cy < 0.0 || cy >= win_h {
            continue;
        }
        let mut run_start: Option<usize> = None;
        for ix in 0..=cols {
            let cx = x0 + (ix as f64 + 0.5) * grid;
            let occupied = ix < cols
                && cx < win_w
                && cx >= 0.0
                && mask_contains(s, (cx, cy), pivot, angle_deg, margin);
            match (run_start, occupied) {
                (None, true) => run_start = Some(ix),
                (Some(start), false) => {
                    rects.push(clamp_rect(
                        [
                            x0 + start as f64 * grid,
                            cy - grid / 2.0,
                            x0 + ix as f64 * grid,
                            cy + grid / 2.0,
                        ],
                        window,
                    ));
                    run_start = None;
                }
                _ => {}
            }
        }
    }
    rects
}

/// Расширение прямоугольника [l, t, r, b] (запас под тень — только для отрисовки).
pub fn pad_rect(
    r: [f64; 4],
    pad_left: f64,
    pad_top: f64,
    pad_right: f64,
    pad_bottom: f64,
) -> [f64; 4] {
    [
        r[0] - pad_left,
        r[1] - pad_top,
        r[2] + pad_right,
        r[3] + pad_bottom,
    ]
}

/// Обрезка прямоугольника по границам окна (logical).
pub fn clamp_rect(r: [f64; 4], window: (f64, f64)) -> [f64; 4] {
    [
        r[0].max(0.0),
        r[1].max(0.0),
        r[2].min(window.0),
        r[3].min(window.1),
    ]
}

/// Logical-прямоугольники в физические px окна: округление и обрезка по границе.
/// В этом виде прямоугольники едут в WM_NCHITTEST, watcher и SetWindowRgn.
pub fn rects_to_physical(
    logical: &[[f64; 4]],
    scale: f64,
    window: (f64, f64),
) -> Vec<(i32, i32, i32, i32)> {
    let (win_w, win_h) = window;
    let pw = (win_w * scale).round().max(1.0);
    let ph = (win_h * scale).round().max(1.0);
    logical
        .iter()
        .map(|r| {
            let l = (r[0] * scale).round().clamp(0.0, pw) as i32;
            let t = (r[1] * scale).round().clamp(0.0, ph) as i32;
            let rr = (r[2] * scale).round().clamp(0.0, pw) as i32;
            let b = (r[3] * scale).round().clamp(0.0, ph) as i32;
            (l, t, rr, b)
        })
        .filter(|(l, t, r, b)| r > l && b > t)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-9;

    fn sil(runs: Vec<Vec<(f64, f64)>>, rect: Option<[f64; 4]>) -> Silhouette {
        Silhouette {
            display: [100.0, 50.0, 160.0, 160.0],
            sample_w: 100,
            sample_h: 100,
            runs,
            rect,
        }
    }

    /// Силуэт «левая половина картинки непрозрачна».
    fn half_left() -> Silhouette {
        let runs = (0..100).map(|_| vec![(0.0, 0.5)]).collect();
        sil(runs, None)
    }

    fn full_square() -> Silhouette {
        let runs = (0..100).map(|_| vec![(0.0, 1.0)]).collect();
        sil(runs, None)
    }

    fn center_pivot(s: &Silhouette) -> (f64, f64) {
        (
            s.display[0] + s.display[2] / 2.0,
            s.display[1] + s.display[3] / 2.0,
        )
    }

    #[test]
    fn rotate_unrotate_identity() {
        let pivot = (42.0, 17.0);
        for &deg in &[0.0, 30.0, 90.0, 180.0, 270.0, -38.0, 48.0] {
            let p = (10.0, -7.5);
            let q = rotate_point(p, pivot, deg);
            let back = unrotate_point(q, pivot, deg);
            assert!(
                (back.0 - p.0).abs() < EPS && (back.1 - p.1).abs() < EPS,
                "angle {deg}"
            );
        }
    }

    #[test]
    fn rotate_is_clockwise_on_screen() {
        // y вниз: точка справа от центра при повороте +90° уходит ВНИЗ,
        // точка слева — вверх (левый край спрайта поднимается к верху окна).
        let pivot = (0.0, 0.0);
        let (x, y) = rotate_point((10.0, 0.0), pivot, 90.0);
        assert!((x - 0.0).abs() < EPS && (y - 10.0).abs() < EPS);
        let (x, y) = rotate_point((-10.0, 0.0), pivot, 90.0);
        assert!((x - 0.0).abs() < EPS && (y + 10.0).abs() < EPS);
    }

    #[test]
    fn mask_zero_angle_matches_silhouette() {
        let s = half_left();
        let pivot = center_pivot(&s);
        let angle = effective_angle(0.0);
        // Внутри левой половины — да, правой — нет.
        assert!(mask_contains(
            &s,
            (s.display[0] + 40.0, s.display[1] + 80.0),
            pivot,
            angle,
            MASK_MARGIN
        ));
        assert!(!mask_contains(
            &s,
            (s.display[0] + 120.0, s.display[1] + 80.0),
            pivot,
            angle,
            MASK_MARGIN
        ));
    }

    #[test]
    fn mask_rotation_quadrants_at_90_180_270() {
        let s = half_left();
        let pivot = center_pivot(&s);
        let above = (pivot.0, pivot.1 - 40.0);
        let below = (pivot.0, pivot.1 + 40.0);
        let left = (pivot.0 - 40.0, pivot.1);
        let right = (pivot.0 + 40.0, pivot.1);
        // +90° (по часовой): левая половина спрайта оказывается сверху.
        assert!(mask_contains(&s, above, pivot, 90.0, MASK_MARGIN));
        assert!(!mask_contains(&s, below, pivot, 90.0, MASK_MARGIN));
        // 180°: левая половина — справа.
        assert!(mask_contains(&s, right, pivot, 180.0, MASK_MARGIN));
        assert!(!mask_contains(&s, left, pivot, 180.0, MASK_MARGIN));
        // 270°: левая половина — снизу.
        assert!(mask_contains(&s, below, pivot, 270.0, MASK_MARGIN));
        assert!(!mask_contains(&s, above, pivot, 270.0, MASK_MARGIN));
    }

    #[test]
    fn mask_pivot_is_always_inside_full_sprite() {
        // Точка вращения (50% 15% размера спрайта) неподвижна под поворотом —
        // для сплошного силуэта она обязана оставаться в маске на любом угле.
        let s = full_square();
        let pivot = (
            s.display[0] + s.display[2] / 2.0,
            s.display[1] + s.display[3] * 0.15,
        );
        for &deg in &[0.0, 7.5, 38.0, 90.0, 180.0, 270.0, -48.0] {
            assert!(
                mask_contains(&s, pivot, pivot, deg, MASK_MARGIN),
                "angle {deg}"
            );
        }
    }

    #[test]
    fn mask_crop_rect_overrides_runs() {
        // Пользовательская обрезка: прямоугольник перекрывает прогоны альфы.
        let mut s = half_left();
        s.rect = Some([0.25, 0.25, 0.75, 0.75]);
        let pivot = center_pivot(&s);
        // Центр обрезки внутри даже при повороте, где runs-силуэт уже не при делах.
        assert!(mask_contains(
            &s,
            (s.display[0] + 120.0, s.display[1] + 80.0),
            pivot,
            0.0,
            MASK_MARGIN
        ));
        assert!(mask_contains(
            &s,
            (s.display[0] + 120.0, s.display[1] + 80.0),
            pivot,
            45.0,
            MASK_MARGIN
        ));
        // Угол обрезки, повёрнутый на 45° вокруг центра, внутри маски...
        let corner_img = (0.75, 0.25); // нормализованный угол обрезки
        let corner_win = (
            s.display[0] + corner_img.0 * s.display[2],
            s.display[1] + corner_img.1 * s.display[3],
        );
        let rotated = rotate_point(corner_win, pivot, 45.0);
        assert!(mask_contains(&s, rotated, pivot, 45.0, MASK_MARGIN));
        // ...а заметно за его пределами — нет.
        let outside = (rotated.0 + s.display[2] * 0.2, rotated.1);
        assert!(!mask_contains(&s, outside, pivot, 45.0, MASK_MARGIN));
    }

    #[test]
    fn mask_margin_dilates_edge() {
        let s = half_left();
        let pivot = center_pivot(&s);
        let edge_x = s.display[0]; // левый край картинки = левый край силуэта
                                   // Чуть за краем (в пределах margin) — ещё маска...
        assert!(mask_contains(
            &s,
            (edge_x - MASK_MARGIN / 2.0, s.display[1] + 80.0),
            pivot,
            0.0,
            MASK_MARGIN
        ));
        // ...заметно дальше — нет.
        assert!(!mask_contains(
            &s,
            (edge_x - MASK_MARGIN * 4.0, s.display[1] + 80.0),
            pivot,
            0.0,
            MASK_MARGIN
        ));
    }

    #[test]
    fn mask_rects_zero_angle_cover_display() {
        let s = full_square();
        let pivot = center_pivot(&s);
        let win = (500.0, 500.0);
        let rects = mask_rects(
            &s,
            pivot,
            0.0,
            win,
            MASK_GRID,
            MASK_MARGIN,
            MASK_RECT_BUDGET,
        );
        assert!(!rects.is_empty());
        let d = s.display;
        // Рамка показа целиком внутри union прямоугольников: углы и центр.
        for &(px, py) in &[
            (d[0] + 1.0, d[1] + 1.0),
            (d[0] + d[2] - 1.0, d[1] + 1.0),
            (d[0] + 1.0, d[1] + d[3] - 1.0),
            (d[0] + d[2] - 1.0, d[1] + d[3] - 1.0),
            (d[0] + d[2] / 2.0, d[1] + d[3] / 2.0),
        ] {
            let hit = rects
                .iter()
                .any(|r| px >= r[0] && px < r[2] && py >= r[1] && py < r[3]);
            assert!(hit, "point ({px}, {py}) not covered");
        }
    }

    #[test]
    fn mask_rects_cover_analytic_mask_at_angle() {
        // Рваный силуэт под поворотом: union прямоугольников накрывает
        // аналитическую маску (обрезки сеткой не срезают видимый спрайт).
        let runs: Vec<Vec<(f64, f64)>> = (0..100)
            .map(|y| {
                let a = (y % 7) as f64 * 0.02;
                let b = 0.35 + (y % 11) as f64 * 0.02;
                vec![(a, b.clamp(0.0, 0.9)), (b + 0.05, 1.0)]
            })
            .collect();
        let s = sil(runs, None);
        let pivot = (
            s.display[0] + s.display[2] / 2.0,
            s.display[1] + s.display[3] * 0.15,
        );
        for &deg in &[12.0, 90.0, 180.0, 270.0, -33.0] {
            let rects = mask_rects(
                &s,
                pivot,
                deg,
                (500.0, 500.0),
                MASK_GRID,
                MASK_MARGIN,
                MASK_RECT_BUDGET,
            );
            // Точки решёткой по окну: каждая точка, где аналитическая маска даёт «да»,
            // обязана попасть в union прямоугольников.
            let step = 6.0;
            let mut x = pivot.0 - s.display[2];
            while x <= pivot.0 + s.display[2] {
                let mut y = pivot.1 - s.display[3];
                while y <= pivot.1 + s.display[3] {
                    // Регион и hit-test существуют только внутри окна: точки за границей
                    // (повёрнутый спрайт может выходить за окно — как и в v1.4.1) не проверяем.
                    if x >= 0.0
                        && y >= 0.0
                        && x < 500.0
                        && y < 500.0
                        && mask_contains(&s, (x, y), pivot, deg, 0.0)
                    {
                        let hit = rects
                            .iter()
                            .any(|r| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]);
                        assert!(hit, "angle {deg}: analytic mask point ({x}, {y}) uncovered");
                    }
                    y += step;
                }
                x += step;
            }
        }
    }

    #[test]
    fn mask_rects_adapt_to_budget() {
        // Шахматный силуэт — худший случай по числу прогонов: сетка огрубляется,
        // бюджет соблюдается, маска не пустая.
        let runs: Vec<Vec<(f64, f64)>> = (0..100)
            .map(|y| {
                if y % 2 == 0 {
                    (0..50)
                        .map(|i| (i as f64 * 0.02, i as f64 * 0.02 + 0.01))
                        .collect()
                } else {
                    Vec::new()
                }
            })
            .collect();
        let s = sil(runs, None);
        let pivot = center_pivot(&s);
        let rects = mask_rects(
            &s,
            pivot,
            30.0,
            (500.0, 500.0),
            MASK_GRID,
            MASK_MARGIN,
            MASK_RECT_BUDGET,
        );
        assert!(!rects.is_empty());
        assert!(rects.len() <= MASK_RECT_BUDGET, "got {} rects", rects.len());
    }

    #[test]
    fn mask_rects_never_leave_window() {
        let s = full_square();
        let pivot = center_pivot(&s);
        let win = (
            s.display[0] + s.display[2] - 5.0,
            s.display[1] + s.display[3] / 2.0,
        );
        let rects = mask_rects(
            &s,
            pivot,
            20.0,
            win,
            MASK_GRID,
            MASK_MARGIN,
            MASK_RECT_BUDGET,
        );
        for r in &rects {
            assert!(r[0] >= 0.0 && r[1] >= 0.0 && r[2] <= win.0 && r[3] <= win.1);
        }
    }

    #[test]
    fn angle_bucket_boundaries() {
        assert_eq!(angle_bucket(0.0, ANGLE_BUCKET_DEG), 0);
        assert_eq!(angle_bucket(0.9, ANGLE_BUCKET_DEG), 0);
        assert_eq!(angle_bucket(1.1, ANGLE_BUCKET_DEG), 1);
        assert_eq!(angle_bucket(-1.1, ANGLE_BUCKET_DEG), -1);
        assert_eq!(angle_bucket(37.9, ANGLE_BUCKET_DEG), 19);
    }

    #[test]
    fn scale_bucket_discriminates_dpi() {
        assert_eq!(scale_bucket(1.0), scale_bucket(1.0005));
        assert_ne!(scale_bucket(1.0), scale_bucket(1.25));
        assert_ne!(scale_bucket(1.0), scale_bucket(2.0));
        assert_eq!(scale_bucket(f64::NAN), 0);
        assert_eq!(scale_bucket(0.0), 0);
    }

    #[test]
    fn effective_angle_zeroes_null_bucket() {
        assert_eq!(effective_angle(0.9), 0.0);
        assert_eq!(effective_angle(-0.9), 0.0);
        assert_eq!(effective_angle(1.1), 1.1);
        assert_eq!(effective_angle(-1.1), -1.1);
    }

    #[test]
    fn rects_to_physical_rounds_and_clamps() {
        let scale = 1.5;
        let win = (100.0, 100.0); // физическое окно 150x150
        let rects = vec![
            [10.0, 10.0, 90.0, 90.0],   // обычный
            [-10.0, -10.0, 50.0, 50.0], // вылезает слева/сверху
            [80.0, 80.0, 120.0, 120.0], // вылезает справа/снизу
            [50.0, 50.0, 50.0, 60.0],   // вырожденный — отфильтрован
        ];
        let phys = rects_to_physical(&rects, scale, win);
        assert_eq!(
            phys,
            vec![(15, 15, 135, 135), (0, 0, 75, 75), (120, 120, 150, 150)]
        );
    }

    #[test]
    fn pad_and_clamp_rect() {
        let r = [10.0, 10.0, 20.0, 20.0];
        assert_eq!(pad_rect(r, 2.0, 3.0, 4.0, 5.0), [8.0, 7.0, 24.0, 25.0]);
        assert_eq!(
            clamp_rect([-5.0, -5.0, 30.0, 30.0], (20.0, 20.0)),
            [0.0, 0.0, 20.0, 20.0]
        );
    }
}
