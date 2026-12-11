"""
Удаление фона у пользовательских изображений персонажа.

Режимы (хранятся в config.json → character.background.mode):
- MODE_AUTO   — «Авто» (по умолчанию): если у PNG уже есть прозрачный фон
                (хотя бы 1 % пикселей по периметру имеют alpha == 0), картинка
                используется БЕЗ любой обработки. Для непрозрачных изображений
                выполняется умная заливка от краёв;
- MODE_NONE   — «Не удалять фон»: пиксели не изменяются вообще;
- MODE_MANUAL — «Пипетка + область от краёв»: заливка по цвету, выбранному
                пипеткой вручную.

Заливка (flood fill) стартует только от периметра картинки и останавливается
на тёмном контуре персонажа, поэтому белые детали внутри контура (прядь волос,
кружева, блики, одежда) остаются нетронутыми.

Параметр edge_band (0–100 %) ограничивает заливку внешней рамкой изображения:
при 30 % удаление разрешено только в пределах внешних 30 % от границ картинки,
а центральная часть персонажа (лицо, волосы) гарантированно защищена.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from PyQt6.QtCore import Qt
from PyQt6.QtGui import QColor, QImage, QPixmap

MODE_AUTO = "auto"
MODE_NONE = "none"
MODE_MANUAL = "manual"
# Устаревшее значение режима: старые config.json сохраняли "flood".
# При чтении оно автоматически превращается в MODE_AUTO.
MODE_FLOOD = "flood"

MODE_LABELS: tuple[tuple[str, str], ...] = (
    (
        MODE_AUTO,
        "Авто (не трогать прозрачные PNG, умный Flood Fill для непрозрачных)",
    ),
    (MODE_NONE, "Не удалять фон (оставить оригинал)"),
    (MODE_MANUAL, "Пипетка + область от краёв"),
)

DEFAULT_KEY_COLOR = "#FFFFFF"
DEFAULT_TOLERANCE = 24
DEFAULT_EDGE_BAND = 30

# Пиксели с такой и меньшей альфой считаются уже прозрачными
_TRANSPARENT_ALPHA = 8
# Достаточно 1 % прозрачных пикселей на периметре, чтобы считать PNG готовым
_MIN_PERIMETER_TRANSPARENT_RATIO = 0.01


def _clamp_int(value: Any, low: int, high: int, fallback: int) -> int:
    try:
        number = int(value)
    except (TypeError, ValueError):
        return fallback
    return max(low, min(high, number))


@dataclass(slots=True)
class BackgroundSettings:
    """Настройки удаления фона, общие для Хаба и оверлея."""

    mode: str = MODE_AUTO
    key_color: str = DEFAULT_KEY_COLOR
    tolerance: int = DEFAULT_TOLERANCE
    edge_band: int = DEFAULT_EDGE_BAND

    @classmethod
    def from_config(cls, raw: Any) -> "BackgroundSettings":
        """Собирает настройки из словаря config.json с безопасными значениями по умолчанию."""
        data = raw if isinstance(raw, dict) else {}

        mode = str(data.get("mode", MODE_AUTO) or MODE_AUTO).strip().lower()
        if mode == MODE_FLOOD:
            mode = MODE_AUTO
        if mode not in (MODE_AUTO, MODE_NONE, MODE_MANUAL):
            mode = MODE_AUTO

        color = QColor(str(data.get("key_color", DEFAULT_KEY_COLOR) or DEFAULT_KEY_COLOR))
        if not color.isValid():
            color = QColor(DEFAULT_KEY_COLOR)

        return cls(
            mode=mode,
            key_color=color.name(QColor.NameFormat.HexRgb).upper(),
            tolerance=_clamp_int(data.get("tolerance"), 5, 100, DEFAULT_TOLERANCE),
            edge_band=_clamp_int(data.get("edge_band"), 0, 100, DEFAULT_EDGE_BAND),
        )

    def to_config(self) -> dict[str, Any]:
        """Представление для записи в config.json."""
        return {
            "mode": self.mode,
            "key_color": self.key_color,
            "tolerance": self.tolerance,
            "edge_band": self.edge_band,
        }


def _image_bytes(image: QImage) -> bytearray:
    """Копия пиксельных данных QImage в виде изменяемого bytearray."""
    raw = image.constBits()
    size = image.sizeInBytes()
    # PyQt6 отдаёт sip.voidptr без известного размера — задаём его явно
    if hasattr(raw, "setsize"):
        raw.setsize(size)
    if hasattr(raw, "tobytes"):
        return bytearray(raw.tobytes())
    return bytearray(bytes(raw))


def image_has_transparency(image: QImage) -> bool:
    """
    Проверяет, есть ли у изображения уже готовый прозрачный фон.

    Сканируется только периметр картинки (рамка в 1 пиксель). Если хотя бы
    1 % этих пикселей имеют alpha == 0, PNG считается прозрачным: в режиме
    «Авто» он загружается как есть, без какой-либо замены белого цвета —
    поэтому белая прядь, кружева и блики внутри персонажа не исчезают.
    """
    if image.isNull() or not image.hasAlphaChannel():
        return False

    source = image.convertToFormat(QImage.Format.Format_RGBA8888)
    width, height = source.width(), source.height()
    if width < 2 or height < 2:
        return False

    bytes_per_line = source.bytesPerLine()
    data = _image_bytes(source)

    total = 2 * width + 2 * (height - 2)
    transparent = 0

    bottom_row = (height - 1) * bytes_per_line
    for x in range(width):
        if data[x * 4 + 3] <= _TRANSPARENT_ALPHA:
            transparent += 1
        if data[bottom_row + x * 4 + 3] <= _TRANSPARENT_ALPHA:
            transparent += 1

    right_col = (width - 1) * 4
    for y in range(1, height - 1):
        row = y * bytes_per_line
        if data[row + 3] <= _TRANSPARENT_ALPHA:
            transparent += 1
        if data[row + right_col + 3] <= _TRANSPARENT_ALPHA:
            transparent += 1

    if transparent <= 0:
        return False
    return transparent >= total * _MIN_PERIMETER_TRANSPARENT_RATIO


def needs_background_removal(image: QImage, settings: BackgroundSettings) -> bool:
    """
    Нужно ли вообще обрабатывать изображение в текущем режиме.

    В режиме «Авто» прозрачные PNG (готовый альфа-канал на периметре) не
    обрабатываются — это сохраняет исходное качество и белые детали персонажа.
    """
    if image.isNull() or settings.mode == MODE_NONE:
        return False
    if settings.mode == MODE_AUTO and image_has_transparency(image):
        return False
    return True


def _flood_fill_from_edges(
    data: bytearray,
    width: int,
    height: int,
    bytes_per_line: int,
    key_rgb: tuple[int, int, int],
    max_dist_sq: float,
    band_px: int,
) -> int:
    """
    Заливка от периметра изображения (scanline flood fill).

    Удаляет только пиксели, достижимые от краёв картинки и совпадающие с цветом
    фона в пределах допуска, поэтому замкнутые белые области внутри персонажа
    остаются нетронутыми. Возвращает количество удалённых пикселей.
    """
    if band_px <= 0:
        return 0

    key_r, key_g, key_b = key_rgb
    visited = bytearray(width * height)
    stack: list[tuple[int, int]] = []

    for x in range(width):
        stack.append((x, 0))
        stack.append((x, height - 1))
    for y in range(height):
        stack.append((0, y))
        stack.append((width - 1, y))

    right_limit = width - band_px
    bottom_limit = height - band_px

    def in_band(x: int, y: int) -> bool:
        return x < band_px or x >= right_limit or y < band_px or y >= bottom_limit

    def matches(index: int) -> bool:
        # Уже прозрачные пиксели не участвуют в заливке: мы не проходим сквозь
        # готовый альфа-канал к белым деталям персонажа (волосы, кружева).
        if data[index + 3] <= _TRANSPARENT_ALPHA:
            return False
        dr = data[index] - key_r
        dg = data[index + 1] - key_g
        db = data[index + 2] - key_b
        return dr * dr + dg * dg + db * db <= max_dist_sq

    removed = 0
    while stack:
        x, y = stack.pop()
        row = y * bytes_per_line
        base = y * width
        if visited[base + x] or not in_band(x, y) or not matches(row + x * 4):
            continue

        left = x
        while left > 0:
            nx = left - 1
            if visited[base + nx] or not in_band(nx, y) or not matches(row + nx * 4):
                break
            left = nx

        right = x
        while right < width - 1:
            nx = right + 1
            if visited[base + nx] or not in_band(nx, y) or not matches(row + nx * 4):
                break
            right = nx

        for xi in range(left, right + 1):
            visited[base + xi] = 1
            data[row + xi * 4 + 3] = 0
        removed += right - left + 1

        for ny in (y - 1, y + 1):
            if ny < 0 or ny >= height:
                continue
            next_row = ny * bytes_per_line
            next_base = ny * width
            xi = left
            while xi <= right:
                if (
                    not visited[next_base + xi]
                    and in_band(xi, ny)
                    and matches(next_row + xi * 4)
                ):
                    stack.append((xi, ny))
                    while (
                        xi <= right
                        and not visited[next_base + xi]
                        and in_band(xi, ny)
                        and matches(next_row + xi * 4)
                    ):
                        xi += 1
                else:
                    xi += 1

    return removed


def remove_background(image: QImage, settings: BackgroundSettings) -> QImage:
    """
    Возвращает копию изображения с удалённым фоном.

    В режиме «Авто» прозрачные PNG возвращаются без изменений. Если режим —
    «не удалять фон» или ничего не было удалено, также возвращается исходный
    объект QImage.
    """
    if not needs_background_removal(image, settings):
        return image

    source = image.convertToFormat(QImage.Format.Format_RGBA8888)
    width, height = source.width(), source.height()
    if width < 3 or height < 3:
        return image

    key = QColor(settings.key_color)
    if not key.isValid():
        key = QColor(DEFAULT_KEY_COLOR)

    tolerance = max(0, min(100, int(settings.tolerance)))
    max_dist_sq = (tolerance * 2.55) ** 2
    band_ratio = max(0, min(100, int(settings.edge_band))) / 100.0
    band_px = int(round(min(width, height) * band_ratio))

    bytes_per_line = source.bytesPerLine()
    data = _image_bytes(source)

    removed = _flood_fill_from_edges(
        data,
        width,
        height,
        bytes_per_line,
        (key.red(), key.green(), key.blue()),
        max_dist_sq,
        band_px,
    )
    if removed == 0:
        return image

    # Держим буфер живым до копирования: QImage не владеет переданной памятью
    buffer_data = bytes(data)
    result = QImage(
        buffer_data, width, height, bytes_per_line, QImage.Format.Format_RGBA8888
    )
    return result.copy()


def apply_to_pixmap(pixmap: QPixmap, settings: BackgroundSettings) -> QPixmap:
    """Применяет удаление фона к QPixmap (для спрайта на рабочем столе)."""
    if pixmap.isNull() or settings.mode == MODE_NONE:
        return pixmap
    image = pixmap.toImage()
    if not needs_background_removal(image, settings):
        return pixmap
    processed = remove_background(image, settings)
    if processed is image:
        return pixmap
    return QPixmap.fromImage(processed)


def _scaled_copy(image: QImage, max_side: int) -> QImage:
    """Возвращает уменьшенную копию для превью (или исходник, если он меньше)."""
    if max(image.width(), image.height()) <= max_side:
        return image
    return image.scaled(
        max_side,
        max_side,
        Qt.AspectRatioMode.KeepAspectRatio,
        Qt.TransformationMode.SmoothTransformation,
    )


def preview_image(
    image: QImage, settings: BackgroundSettings, max_side: int = 320
) -> QImage:
    """
    Уменьшенная копия для быстрого предпросмотра в Хабе.

    Прозрачные PNG (режим «Авто») и режим «не удалять фон» только масштабируются
    один раз — без повторной обработки и потери качества. Для непрозрачных
    изображений заливка выполняется на уменьшенной копии, чтобы ползунки
    оставались отзывчивыми даже на больших исходниках.
    """
    if image.isNull():
        return image

    scaled = _scaled_copy(image, max_side)
    if not needs_background_removal(image, settings):
        return scaled
    return remove_background(scaled, settings)

