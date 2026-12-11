"""
Модуль главного окна настроек (Хаб).

Позволяет пользователю настроить:
1. Подключение к API (Base URL, API Key, список моделей с переключением,
   лимит контекста, опциональная стоимость 1M input/output токенов);
2. Персонажа (загрузка PNG / GIF / SVG для каждой эмоции с живым предпросмотром
   и размером на экране, либо сброс к встроенному векторному смайлику);
3. Системный промпт (характер) и «Режим вредины»;
4. Блок «Приватность» (чекбокс реакции на буфер обмена, по умолчанию выключен,
   подсказка рядом с галочкой и окно предупреждения безопасности при первом включении);
5. Кнопку «Запустить помощника на рабочий стол» (сворачивает Хаб в системный трей).
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

from PyQt6.QtCore import QRectF, QSize, Qt, QTimer, pyqtSignal
from PyQt6.QtGui import (
    QCloseEvent,
    QColor,
    QImage,
    QMovie,
    QPainter,
    QPen,
    QPixmap,
)
from PyQt6.QtWidgets import (
    QCheckBox,
    QComboBox,
    QDoubleSpinBox,
    QFileDialog,
    QFormLayout,
    QFrame,
    QGridLayout,
    QGroupBox,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QMainWindow,
    QMessageBox,
    QPlainTextEdit,
    QPushButton,
    QScrollArea,
    QSlider,
    QSpinBox,
    QVBoxLayout,
    QWidget,
)

try:
    from PyQt6.QtSvg import QSvgRenderer
except ImportError:  # pragma: no cover
    QSvgRenderer = None  # type: ignore[assignment]

from bg_removal import (
    DEFAULT_EDGE_BAND,
    DEFAULT_KEY_COLOR,
    DEFAULT_TOLERANCE,
    MODE_AUTO,
    MODE_LABELS,
    MODE_MANUAL,
    MODE_NONE,
    BackgroundSettings,
    needs_background_removal,
    preview_image,
    remove_background,
)
from config import CONFIGURABLE_EMOTIONS, ConfigManager
from overlay import create_app_icon, draw_default_mascot

# Базовый размер персонажа (1.0x) — совпадает с PetOverlay.BASE_PET_SIZE
BASE_PET_SIZE = 160


class EmotionPreviewWidget(QLabel):
    """Компактный квадрат предпросмотра эмоции (пользовательская картинка или векторный смайлик)."""

    def __init__(
        self,
        emotion: str,
        size: int = 58,
        config: ConfigManager | None = None,
        parent: QWidget | None = None,
    ) -> None:
        super().__init__(parent)
        self.emotion = emotion
        self._size = size
        self._config = config
        self._movie: QMovie | None = None
        self.setFixedSize(size, size)
        self.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self.setStyleSheet(
            """
            QLabel {
                background-color: #0D1320;
                border: 1px solid #2A354D;
                border-radius: 10px;
            }
            """
        )

    def set_image_path(self, path_str: str) -> None:
        """Отображает выбранный PNG / GIF / SVG либо встроенный векторный смайлик."""
        if self._movie is not None:
            self._movie.stop()
            self._movie.deleteLater()
            self._movie = None
        self.setMovie(None)

        cleaned = (path_str or "").strip()
        path = Path(cleaned) if cleaned else None

        if path is not None and path.is_file():
            suffix = path.suffix.lower()
            if suffix == ".gif":
                movie = QMovie(str(path))
                if movie.isValid():
                    movie.setScaledSize(self.size())
                    self._movie = movie
                    self.setMovie(movie)
                    movie.start()
                    return
            elif suffix == ".svg" and QSvgRenderer is not None:
                renderer = QSvgRenderer(str(path))
                if renderer.isValid():
                    pix = QPixmap(self._size - 8, self._size - 8)
                    pix.fill(Qt.GlobalColor.transparent)
                    painter = QPainter(pix)
                    renderer.render(painter)
                    painter.end()
                    self.setPixmap(pix)
                    return
            else:
                pix = QPixmap(str(path))
                if not pix.isNull():
                    if self._config is not None:
                        settings = BackgroundSettings.from_config(self._config.background)
                        # Прозрачные PNG и режим «не удалять фон» не обрабатываем:
                        # миниатюра масштабируется напрямую из оригинала без потерь.
                        image = pix.toImage()
                        if needs_background_removal(image, settings):
                            pix = QPixmap.fromImage(
                                preview_image(
                                    image,
                                    settings,
                                    max_side=max(256, (self._size - 8) * 4),
                                )
                            )
                    self.setPixmap(
                        pix.scaled(
                            self._size - 8,
                            self._size - 8,
                            Qt.AspectRatioMode.KeepAspectRatio,
                            Qt.TransformationMode.SmoothTransformation,
                        )
                    )
                    return

        # Запасной вариант — рисуем встроенного векторного смайлика для этой эмоции
        pix = QPixmap(self._size - 6, self._size - 6)
        pix.fill(Qt.GlobalColor.transparent)
        painter = QPainter(pix)
        draw_default_mascot(
            painter,
            QRectF(2, 2, pix.width() - 4, pix.height() - 4),
            emotion=self.emotion,
            phase=0.0,
            is_blinking=False,
        )
        painter.end()
        self.setPixmap(pix)


class CharacterSizePreview(QWidget):
    """
    Живой предпросмотр персонажа в реальном размере (1:1).

    Показывает, какого размера персонаж будет на рабочем столе, пока пользователь
    перетаскивает ползунок «Размер персонажа».
    """

    def __init__(self, config: ConfigManager, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.config = config
        self._size = BASE_PET_SIZE
        self._movie: QMovie | None = None
        self._pixmap: QPixmap | None = None
        self._svg_renderer: Any = None
        self._bg_settings = BackgroundSettings.from_config(config.background)
        self._bg_cache: dict[int, QPixmap] = {}
        self.set_size(self._size)

    def set_size(self, px: int) -> None:
        """Меняет реальный размер предпросмотра и перезагружает графику."""
        self._size = max(40, int(px))
        self.setFixedSize(self._size + 28, self._size + 28)
        self._reload_media()
        self.update()

    def _reload_media(self) -> None:
        if self._movie is not None:
            self._movie.stop()
            self._movie.deleteLater()
            self._movie = None
        self._pixmap = None
        self._svg_renderer = None
        self._bg_cache.clear()
        self._bg_settings = BackgroundSettings.from_config(self.config.background)

        path_str = self.config.get_emotion_image("idle")
        path = Path(path_str) if path_str else None
        if path is None or not path.is_file():
            return

        suffix = path.suffix.lower()
        if suffix == ".gif":
            movie = QMovie(str(path))
            if movie.isValid():
                movie.setScaledSize(QSize(self._size, self._size))
                movie.frameChanged.connect(lambda _frame: self.update())
                self._movie = movie
                movie.start()
        elif suffix == ".svg" and QSvgRenderer is not None:
            renderer = QSvgRenderer(str(path))
            if renderer.isValid():
                self._svg_renderer = renderer
        else:
            pix = QPixmap(str(path))
            if not pix.isNull():
                self._pixmap = self._apply_background(pix)

    def _apply_background(self, pixmap: QPixmap) -> QPixmap:
        """Удаляет фон у кадра предпросмотра с кэшированием по cacheKey."""
        if pixmap.isNull() or self._bg_settings.mode == MODE_NONE:
            return pixmap

        image = pixmap.toImage()
        # Прозрачный PNG не обрабатываем: показываем полный оригинал и
        # масштабируем его один раз при отрисовке — без двойной потери качества.
        if not needs_background_removal(image, self._bg_settings):
            return pixmap

        cache_key = pixmap.cacheKey()
        cached = self._bg_cache.get(cache_key)
        if cached is not None:
            return cached

        # Для непрозрачных картинок ограничиваем разрешение обработки, но
        # держим его достаточно высоким (не меньше 512 px) для чёткого превью.
        limit = max(512, self._size * 2)
        if max(image.width(), image.height()) > limit:
            image = image.scaled(
                limit,
                limit,
                Qt.AspectRatioMode.KeepAspectRatio,
                Qt.TransformationMode.SmoothTransformation,
            )
        processed = QPixmap.fromImage(remove_background(image, self._bg_settings))
        if len(self._bg_cache) > 120:
            self._bg_cache.clear()
        self._bg_cache[cache_key] = processed
        return processed

    def paintEvent(self, event: Any) -> None:  # noqa: N802
        del event
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        painter.setRenderHint(QPainter.RenderHint.SmoothPixmapTransform, True)

        frame = QRectF(0.5, 0.5, self.width() - 1, self.height() - 1)
        painter.setPen(QPen(QColor("#2A354D"), 1, Qt.PenStyle.DashLine))
        painter.setBrush(QColor("#0D1320"))
        painter.drawRoundedRect(frame, 12, 12)

        target = QRectF(14, 14, self._size, self._size)

        if self._movie is not None:
            current = self._movie.currentPixmap()
            if not current.isNull():
                self._draw_pixmap(painter, self._apply_background(current), target)
        elif self._svg_renderer is not None:
            self._draw_svg(painter, target)
        elif self._pixmap is not None:
            self._draw_pixmap(painter, self._pixmap, target)
        else:
            draw_default_mascot(
                painter,
                target,
                emotion="idle",
                phase=0.0,
                is_blinking=False,
            )

        painter.end()

    def _draw_pixmap(self, painter: QPainter, pixmap: QPixmap, target: QRectF) -> None:
        scaled = pixmap.scaled(
            int(target.width()),
            int(target.height()),
            Qt.AspectRatioMode.KeepAspectRatio,
            Qt.TransformationMode.SmoothTransformation,
        )
        x = target.left() + (target.width() - scaled.width()) / 2.0
        y = target.top() + (target.height() - scaled.height()) / 2.0
        painter.drawPixmap(int(x), int(y), scaled)

    def _draw_svg(self, painter: QPainter, target: QRectF) -> None:
        default_size = self._svg_renderer.defaultSize()
        if default_size.isEmpty():
            self._svg_renderer.render(painter, target)
            return
        scale = min(
            target.width() / default_size.width(),
            target.height() / default_size.height(),
        )
        draw_w = default_size.width() * scale
        draw_h = default_size.height() * scale
        centered = QRectF(
            target.left() + (target.width() - draw_w) / 2.0,
            target.top() + (target.height() - draw_h) / 2.0,
            draw_w,
            draw_h,
        )
        self._svg_renderer.render(painter, centered)


def _load_source_image(path_str: str) -> QImage | None:
    """Загружает первый кадр PNG / GIF или растеризует SVG для предпросмотра фона."""
    cleaned = (path_str or "").strip()
    if not cleaned:
        return None

    path = Path(cleaned)
    if not path.is_file():
        return None

    suffix = path.suffix.lower()
    if suffix == ".gif":
        movie = QMovie(str(path))
        if not movie.isValid():
            return None
        movie.jumpToFrame(0)
        image = movie.currentImage()
        movie.deleteLater()
        return None if image.isNull() else image

    if suffix == ".svg" and QSvgRenderer is not None:
        renderer = QSvgRenderer(str(path))
        if not renderer.isValid():
            return None
        size = renderer.defaultSize()
        if size.isEmpty():
            size = QSize(256, 256)
        image = QImage(size, QImage.Format.Format_ARGB32)
        image.fill(Qt.GlobalColor.transparent)
        painter = QPainter(image)
        renderer.render(painter)
        painter.end()
        return image

    image = QImage(str(path))
    return None if image.isNull() else image


class BackgroundPreviewWidget(QWidget):
    """
    Предпросмотр удаления фона с пипеткой и рамкой защищённой зоны.

    Показывает шахматную подложку (прозрачность), обработанное изображение и
    пунктирную рамку, ограничивающую область, в которой разрешено удаление.
    """

    color_picked = pyqtSignal(QColor)

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self._source: QImage | None = None
        self._processed: QImage | None = None
        self._settings = BackgroundSettings()
        self._pipette_active = False
        self._image_rect = QRectF()
        self.setFixedSize(232, 232)
        self.setToolTip(
            "Предпросмотр удаления фона. Включите «Пипетку» и кликните по картинке, "
            "чтобы выбрать цвет фона."
        )

    def set_source_path(self, path_str: str) -> None:
        """Загружает исходное изображение эмоции (обычно Idle)."""
        self._source = _load_source_image(path_str)
        self._recompute()

    def set_settings(
        self, settings: BackgroundSettings, *, recompute: bool = True
    ) -> None:
        """Обновляет настройки; при recompute=False перерисовывается только рамка."""
        self._settings = settings
        if recompute:
            self._recompute()
        else:
            self.update()

    def set_pipette_active(self, active: bool) -> None:
        """Включает режим выбора цвета кликом по превью."""
        self._pipette_active = active
        self.setCursor(
            Qt.CursorShape.CrossCursor if active else Qt.CursorShape.ArrowCursor
        )
        self.update()

    def _recompute(self) -> None:
        if self._source is None or self._source.isNull():
            self._processed = None
        else:
            # 512 px достаточно для чёткого превью 232 px и при этом быстро
            self._processed = preview_image(self._source, self._settings, max_side=512)
        self.update()

    def _draw_checkerboard(self, painter: QPainter, rect: QRectF) -> None:
        painter.save()
        painter.setClipRect(rect)
        painter.fillRect(rect, QColor("#0F172A"))
        painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(QColor("#16203A"))
        cell = 10
        row = 0
        y = rect.top()
        while y < rect.bottom():
            x = rect.left() + (cell if row % 2 else 0)
            while x < rect.right():
                painter.drawRect(QRectF(x, y, cell, cell))
                x += cell * 2
            y += cell
            row += 1
        painter.restore()

    def paintEvent(self, event: Any) -> None:  # noqa: N802
        del event
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        painter.setRenderHint(QPainter.RenderHint.SmoothPixmapTransform, True)

        frame = QRectF(0.5, 0.5, self.width() - 1, self.height() - 1)
        painter.setPen(QPen(QColor("#2A354D"), 1))
        painter.setBrush(QColor("#0D1320"))
        painter.drawRoundedRect(frame, 12, 12)

        inner = QRectF(10, 10, self.width() - 20, self.height() - 20)
        self._draw_checkerboard(painter, inner)

        image = self._processed
        if image is None or image.isNull():
            self._image_rect = QRectF()
            painter.setPen(QColor("#64748B"))
            painter.drawText(
                inner,
                int(Qt.AlignmentFlag.AlignCenter),
                "Нет изображения",
            )
            painter.end()
            return

        scaled = image.scaled(
            int(inner.width()),
            int(inner.height()),
            Qt.AspectRatioMode.KeepAspectRatio,
            Qt.TransformationMode.SmoothTransformation,
        )
        draw_w = float(scaled.width())
        draw_h = float(scaled.height())
        self._image_rect = QRectF(
            inner.left() + (inner.width() - draw_w) / 2.0,
            inner.top() + (inner.height() - draw_h) / 2.0,
            draw_w,
            draw_h,
        )
        painter.drawImage(self._image_rect, scaled)

        band_ratio = max(0, min(100, int(self._settings.edge_band))) / 100.0
        if 0.0 < band_ratio < 0.5:
            band_px = min(draw_w, draw_h) * band_ratio
            protected = self._image_rect.adjusted(band_px, band_px, -band_px, -band_px)
            if protected.width() > 2 and protected.height() > 2:
                painter.setPen(QPen(QColor("#38BDF8"), 1, Qt.PenStyle.DashLine))
                painter.setBrush(Qt.BrushStyle.NoBrush)
                painter.drawRect(protected)

        painter.end()

    def mousePressEvent(self, event: Any) -> None:  # noqa: N802
        if (
            not self._pipette_active
            or self._source is None
            or self._image_rect.isEmpty()
        ):
            super().mousePressEvent(event)
            return

        pos = event.position()
        if not self._image_rect.contains(pos):
            return

        rel_x = (pos.x() - self._image_rect.left()) / self._image_rect.width()
        rel_y = (pos.y() - self._image_rect.top()) / self._image_rect.height()
        px = min(self._source.width() - 1, max(0, int(rel_x * self._source.width())))
        py = min(self._source.height() - 1, max(0, int(rel_y * self._source.height())))

        color = self._source.pixelColor(px, py)
        if color.isValid():
            self.color_picked.emit(color)


class HubWindow(QMainWindow):
    """
    Главное окно управления и настроек Glebus AI-Agent.

    Сигналы:
    - settings_changed(): пользователь изменил настройки (обновить оверлей и чат);
    - launch_pet_requested(): нажата кнопка «Запустить помощника на рабочий стол»;
    - exit_requested(): пользователь закрыл Хаб до запуска персонажа на рабочий стол.
    """

    settings_changed = pyqtSignal()
    launch_pet_requested = pyqtSignal()
    hide_all_pets_requested = pyqtSignal()
    exit_requested = pyqtSignal()

    def __init__(self, config: ConfigManager, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.config = config
        self._loading_ui = False
        self._minimize_to_tray_on_close = False

        self.setWindowTitle("Glebus AI-Agent — Центр управления (Хаб)")
        self.setWindowIcon(create_app_icon(64))
        self.resize(780, 720)
        self.setMinimumSize(660, 560)

        self._emotion_previews: dict[str, EmotionPreviewWidget] = {}
        self._emotion_path_labels: dict[str, QLabel] = {}
        self._bg_color_hex: str = DEFAULT_KEY_COLOR

        self._apply_theme()
        self._build_ui()
        self.load_values_from_config()

    def set_tray_active(self, active: bool) -> None:
        """Если помощник уже запущен, закрытие Хаба прячет его в трей вместо выхода."""
        self._minimize_to_tray_on_close = active

    def update_session_stats(
        self, input_tokens: int, output_tokens: int, cost: float
    ) -> None:
        """Обновляет сводку расхода токенов и стоимости в нижней части Хаба."""
        self._session_stats_lbl.setText(
            f"Текущая сессия: {input_tokens} input / {output_tokens} output токенов  "
            f"|  Потрачено: ${cost:.5f}"
        )

    def _apply_theme(self) -> None:
        self.setStyleSheet(
            """
            QMainWindow, QWidget {
                background-color: #0D111A;
                color: #E2E8F0;
                font-family: "Segoe UI", Arial, sans-serif;
                font-size: 13px;
            }
            QGroupBox {
                background-color: #131926;
                border: 1px solid #243047;
                border-radius: 12px;
                margin-top: 14px;
                padding: 16px 14px 14px 14px;
                font-weight: 700;
                color: #F8FAFC;
            }
            QGroupBox::title {
                subcontrol-origin: margin;
                left: 14px;
                padding: 0 6px;
                color: #38BDF8;
                font-size: 13px;
            }
            QLineEdit, QComboBox, QSpinBox, QDoubleSpinBox, QPlainTextEdit {
                background-color: #0B101B;
                color: #F8FAFC;
                border: 1px solid #2A364F;
                border-radius: 8px;
                padding: 6px 10px;
                selection-background-color: #2563EB;
            }
            QLineEdit:focus, QComboBox:focus, QSpinBox:focus,
            QDoubleSpinBox:focus, QPlainTextEdit:focus {
                border-color: #38BDF8;
            }
            QComboBox QAbstractItemView {
                background-color: #131926;
                color: #F8FAFC;
                selection-background-color: #2563EB;
                border: 1px solid #2A364F;
            }
            QPushButton {
                background-color: #1D2638;
                color: #E2E8F0;
                border: 1px solid #2E3B56;
                border-radius: 8px;
                padding: 6px 12px;
                font-weight: 600;
            }
            QPushButton:hover {
                background-color: #27344E;
                border-color: #3B4E73;
            }
            QCheckBox {
                spacing: 8px;
                background: transparent;
            }
            QCheckBox::indicator {
                width: 18px;
                height: 18px;
                border-radius: 5px;
                border: 1px solid #475569;
                background-color: #0B101B;
            }
            QCheckBox::indicator:checked {
                background-color: #2563EB;
                border-color: #3B82F6;
            }
            QScrollArea {
                border: none;
                background: transparent;
            }
            QScrollBar:vertical {
                background: #0D111A;
                width: 8px;
            }
            QScrollBar::handle:vertical {
                background: #334155;
                border-radius: 4px;
                min-height: 28px;
            }
            QScrollBar::add-line:vertical, QScrollBar::sub-line:vertical {
                height: 0px;
            }
            """
        )

    def _build_ui(self) -> None:
        central = QWidget(self)
        self.setCentralWidget(central)

        root_layout = QVBoxLayout(central)
        root_layout.setContentsMargins(16, 14, 16, 14)
        root_layout.setSpacing(12)

        # Верхний заголовок Хаба
        header_box = QHBoxLayout()
        title_col = QVBoxLayout()
        title_col.setSpacing(2)

        title = QLabel("Glebus AI-Agent")
        title.setStyleSheet("font-size: 20px; font-weight: 800; color: #F8FAFC;")
        subtitle = QLabel(
            "Настройте подключение к ИИ, внешний вид питомца и параметры приватности. "
            "Все изменения автоматически сохраняются в config.json."
        )
        subtitle.setStyleSheet("font-size: 12px; color: #94A3B8;")
        subtitle.setWordWrap(True)

        title_col.addWidget(title)
        title_col.addWidget(subtitle)
        header_box.addLayout(title_col, stretch=1)
        root_layout.addLayout(header_box)

        # Прокручиваемая область с 4 основными блоками настроек
        scroll = QScrollArea(central)
        scroll.setWidgetResizable(True)
        content = QWidget()
        content_layout = QVBoxLayout(content)
        content_layout.setContentsMargins(0, 0, 6, 8)
        content_layout.setSpacing(12)

        content_layout.addWidget(self._build_api_group())
        content_layout.addWidget(self._build_character_group())
        content_layout.addWidget(self._build_persona_group())
        content_layout.addWidget(self._build_privacy_group())
        content_layout.addStretch(1)

        scroll.setWidget(content)
        root_layout.addWidget(scroll, stretch=1)

        # Нижняя панель действий и статистики сессии
        footer = QFrame(central)
        footer.setStyleSheet(
            """
            QFrame {
                background-color: #131926;
                border: 1px solid #243047;
                border-radius: 12px;
            }
            """
        )
        footer_layout = QHBoxLayout(footer)
        footer_layout.setContentsMargins(14, 10, 14, 10)
        footer_layout.setSpacing(12)

        self._session_stats_lbl = QLabel(
            "Текущая сессия: 0 input / 0 output токенов  |  Потрачено: $0.00000"
        )
        self._session_stats_lbl.setStyleSheet(
            "color: #94A3B8; font-size: 12px; border: none; background: transparent;"
        )
        footer_layout.addWidget(self._session_stats_lbl, stretch=1)

        self._remove_pets_btn = QPushButton("Убрать всех агентов")
        self._remove_pets_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        self._remove_pets_btn.setMinimumHeight(40)
        self._remove_pets_btn.setToolTip(
            "Скрыть всех присутствующих на рабочем столе агентов и пузыри раздумий"
        )
        self._remove_pets_btn.setStyleSheet(
            """
            QPushButton {
                background-color: #2A1620;
                color: #FCA5A5;
                border: 1px solid #7F1D1D;
                border-radius: 10px;
                padding: 8px 16px;
                font-size: 13px;
                font-weight: 600;
            }
            QPushButton:hover {
                background-color: #3F1D2B;
                border-color: #B91C1C;
                color: #FECACA;
            }
            QPushButton:pressed {
                background-color: #501B28;
            }
            """
        )
        self._remove_pets_btn.clicked.connect(self.hide_all_pets_requested.emit)
        footer_layout.addWidget(self._remove_pets_btn)

        self._launch_btn = QPushButton("Запустить помощника на рабочий стол")
        self._launch_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        self._launch_btn.setMinimumHeight(40)
        self._launch_btn.setStyleSheet(
            """
            QPushButton {
                background-color: #2563EB;
                color: #FFFFFF;
                border: none;
                border-radius: 10px;
                padding: 8px 20px;
                font-size: 13px;
                font-weight: 700;
            }
            QPushButton:hover {
                background-color: #1D4ED8;
            }
            QPushButton:pressed {
                background-color: #1E40AF;
            }
            """
        )
        self._launch_btn.clicked.connect(self._on_launch_clicked)
        footer_layout.addWidget(self._launch_btn)

        root_layout.addWidget(footer)

    # --- Блок 1: Подключение к API ---

    def _build_api_group(self) -> QGroupBox:
        group = QGroupBox("1. Подключение к API")
        form = QFormLayout(group)
        form.setSpacing(10)
        form.setLabelAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)

        # Base URL
        self._base_url_edit = QLineEdit()
        self._base_url_edit.setPlaceholderText("https://openai.com или http://localhost:11434/v1")
        self._base_url_edit.textChanged.connect(self._on_api_fields_changed)
        form.addRow("Base URL:", self._base_url_edit)

        # API Key с кнопкой показать/скрыть
        key_row = QHBoxLayout()
        key_row.setSpacing(6)
        self._api_key_edit = QLineEdit()
        self._api_key_edit.setEchoMode(QLineEdit.EchoMode.Password)
        self._api_key_edit.setPlaceholderText("sk-...")
        self._api_key_edit.textChanged.connect(self._on_api_fields_changed)

        self._toggle_key_btn = QPushButton("Показать")
        self._toggle_key_btn.setCheckable(True)
        self._toggle_key_btn.setFixedWidth(92)
        self._toggle_key_btn.toggled.connect(self._on_toggle_key_visibility)
        key_row.addWidget(self._api_key_edit, stretch=1)
        key_row.addWidget(self._toggle_key_btn)
        form.addRow("API Key:", key_row)

        # Выбор активной модели + добавление/удаление моделей в списке
        model_col = QVBoxLayout()
        model_col.setSpacing(6)

        select_row = QHBoxLayout()
        select_row.setSpacing(6)
        self._model_combo = QComboBox()
        self._model_combo.currentTextChanged.connect(self._on_api_fields_changed)

        self._remove_model_btn = QPushButton("Удалить")
        self._remove_model_btn.setToolTip("Удалить выбранную модель из списка")
        self._remove_model_btn.setFixedWidth(92)
        self._remove_model_btn.clicked.connect(self._on_remove_model)
        select_row.addWidget(self._model_combo, stretch=1)
        select_row.addWidget(self._remove_model_btn)
        model_col.addLayout(select_row)

        add_row = QHBoxLayout()
        add_row.setSpacing(6)
        self._new_model_edit = QLineEdit()
        self._new_model_edit.setPlaceholderText("Добавить новую модель (например: gpt-4.1, llama3.2)")
        self._add_model_btn = QPushButton("Сохранить")
        self._add_model_btn.setFixedWidth(92)
        self._add_model_btn.clicked.connect(self._on_add_model)
        add_row.addWidget(self._new_model_edit, stretch=1)
        add_row.addWidget(self._add_model_btn)
        model_col.addLayout(add_row)

        form.addRow("Модель:", model_col)

        # Лимит контекста и опциональная стоимость 1M токенов
        limits_row = QHBoxLayout()
        limits_row.setSpacing(12)

        self._context_spin = QSpinBox()
        self._context_spin.setRange(2, 100)
        self._context_spin.setSuffix(" сообщ.")
        self._context_spin.valueChanged.connect(self._on_api_fields_changed)
        limits_row.addWidget(self._context_spin)

        limits_row.addWidget(QLabel("Цена 1M in ($):"))
        self._in_price_spin = QDoubleSpinBox()
        self._in_price_spin.setRange(0.0, 500.0)
        self._in_price_spin.setDecimals(3)
        self._in_price_spin.setSingleStep(0.05)
        self._in_price_spin.valueChanged.connect(self._on_api_fields_changed)
        limits_row.addWidget(self._in_price_spin)

        limits_row.addWidget(QLabel("1M out ($):"))
        self._out_price_spin = QDoubleSpinBox()
        self._out_price_spin.setRange(0.0, 500.0)
        self._out_price_spin.setDecimals(3)
        self._out_price_spin.setSingleStep(0.05)
        self._out_price_spin.valueChanged.connect(self._on_api_fields_changed)
        limits_row.addWidget(self._out_price_spin)

        form.addRow("Лимит контекста:", limits_row)
        return group

    # --- Блок 2: Настройка персонажа ---

    def _build_character_group(self) -> QGroupBox:
        group = QGroupBox("2. Настройка персонажа (PNG, GIF, SVG)")
        layout = QVBoxLayout(group)
        layout.setSpacing(10)

        hint = QLabel(
            "Загрузите свои изображения для каждой эмоции. Если файл не выбран, "
            "отрисовывается встроенный векторный смайлик с живыми эмоциями."
        )
        hint.setWordWrap(True)
        hint.setStyleSheet("color: #94A3B8; font-size: 12px; background: transparent;")
        layout.addWidget(hint)

        grid = QGridLayout()
        grid.setHorizontalSpacing(10)
        grid.setVerticalSpacing(8)

        for row_idx, (emotion_key, emotion_label) in enumerate(CONFIGURABLE_EMOTIONS):
            preview = EmotionPreviewWidget(emotion_key, size=56, config=self.config)
            self._emotion_previews[emotion_key] = preview
            grid.addWidget(preview, row_idx, 0)

            info_col = QVBoxLayout()
            info_col.setSpacing(2)
            name_lbl = QLabel(emotion_label)
            name_lbl.setStyleSheet("font-weight: 600; background: transparent;")
            path_lbl = QLabel("Встроенный векторный смайлик")
            path_lbl.setStyleSheet(
                "color: #94A3B8; font-size: 11px; background: transparent;"
            )
            self._emotion_path_labels[emotion_key] = path_lbl
            info_col.addWidget(name_lbl)
            info_col.addWidget(path_lbl)
            grid.addLayout(info_col, row_idx, 1)

            choose_btn = QPushButton("Выбрать…")
            choose_btn.setFixedWidth(96)
            choose_btn.clicked.connect(
                lambda _checked=False, key=emotion_key: self._on_choose_emotion_file(key)
            )
            grid.addWidget(choose_btn, row_idx, 2)

            reset_btn = QPushButton("Сбросить")
            reset_btn.setFixedWidth(88)
            reset_btn.clicked.connect(
                lambda _checked=False, key=emotion_key: self._on_reset_emotion_file(key)
            )
            grid.addWidget(reset_btn, row_idx, 3)

        grid.setColumnStretch(1, 1)
        layout.addLayout(grid)

        # Размер персонажа на экране
        size_row = QHBoxLayout()
        size_row.setSpacing(10)
        size_row.addWidget(QLabel("Размер персонажа на экране:"))
        self._size_slider = QSlider(Qt.Orientation.Horizontal)
        self._size_slider.setRange(80, 350)
        self._size_slider.setSingleStep(5)
        self._size_slider.setPageStep(20)
        self._size_slider.valueChanged.connect(self._on_size_changed)
        self._size_value_lbl = QLabel("1.0x")
        self._size_value_lbl.setFixedWidth(64)
        self._size_value_lbl.setAlignment(
            Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter
        )
        self._size_value_lbl.setStyleSheet("font-weight: 600; background: transparent;")
        size_row.addWidget(self._size_slider, stretch=1)
        size_row.addWidget(self._size_value_lbl)
        layout.addLayout(size_row)

        # Живой предпросмотр реального размера персонажа (1:1)
        preview_row = QHBoxLayout()
        preview_row.setSpacing(12)
        self._size_preview = CharacterSizePreview(self.config)
        preview_row.addWidget(
            self._size_preview, alignment=Qt.AlignmentFlag.AlignTop
        )
        preview_hint = QLabel(
            "Предпросмотр в реальном размере (1:1).\n"
            "1.0x — базовый размер 160 px, 1.5x — 240 px, 2.0x — 320 px."
        )
        preview_hint.setWordWrap(True)
        preview_hint.setStyleSheet(
            "color: #94A3B8; font-size: 12px; background: transparent;"
        )
        preview_row.addWidget(preview_hint, stretch=1)
        layout.addLayout(preview_row)

        layout.addWidget(self._build_background_group())

        return group

    def _build_background_group(self) -> QGroupBox:
        """Блок настроек удаления фона у пользовательских картинок."""
        group = QGroupBox("Фон изображений персонажа")
        layout = QVBoxLayout(group)
        layout.setSpacing(8)

        hint = QLabel(
            "В режиме «Авто» PNG с уже прозрачным фоном загружается как есть — "
            "белая прядь, кружева и блики сохраняются. У непрозрачных картинок фон "
            "удаляется заливкой от краёв и останавливается на тёмном контуре персонажа."
        )
        hint.setWordWrap(True)
        hint.setStyleSheet("color: #94A3B8; font-size: 12px; background: transparent;")
        layout.addWidget(hint)

        mode_row = QHBoxLayout()
        mode_row.setSpacing(10)
        mode_row.addWidget(QLabel("Режим фона:"))
        self._bg_mode_combo = QComboBox()
        for mode_key, mode_label in MODE_LABELS:
            self._bg_mode_combo.addItem(mode_label, mode_key)
        self._bg_mode_combo.currentIndexChanged.connect(self._on_bg_mode_changed)
        mode_row.addWidget(self._bg_mode_combo, stretch=1)
        layout.addLayout(mode_row)

        pipette_row = QHBoxLayout()
        pipette_row.setSpacing(10)
        self._bg_pipette_btn = QPushButton("Пипетка")
        self._bg_pipette_btn.setCheckable(True)
        self._bg_pipette_btn.setFixedWidth(110)
        self._bg_pipette_btn.setToolTip(
            "Включите и кликните по превью, чтобы выбрать цвет фона"
        )
        self._bg_pipette_btn.toggled.connect(self._on_bg_pipette_toggled)
        pipette_row.addWidget(self._bg_pipette_btn)

        self._bg_color_swatch = QLabel()
        self._bg_color_swatch.setFixedSize(26, 26)
        pipette_row.addWidget(self._bg_color_swatch)

        self._bg_color_hex_lbl = QLabel(DEFAULT_KEY_COLOR)
        self._bg_color_hex_lbl.setStyleSheet(
            "font-family: monospace; background: transparent;"
        )
        pipette_row.addWidget(self._bg_color_hex_lbl)
        pipette_row.addStretch(1)
        layout.addLayout(pipette_row)

        tolerance_row = QHBoxLayout()
        tolerance_row.setSpacing(10)
        tolerance_row.addWidget(QLabel("Допуск цвета:"))
        self._bg_tolerance_slider = QSlider(Qt.Orientation.Horizontal)
        self._bg_tolerance_slider.setRange(5, 100)
        self._bg_tolerance_slider.setValue(DEFAULT_TOLERANCE)
        self._bg_tolerance_slider.valueChanged.connect(self._on_bg_tolerance_changed)
        self._bg_tolerance_value = QLabel(str(DEFAULT_TOLERANCE))
        self._bg_tolerance_value.setFixedWidth(40)
        self._bg_tolerance_value.setAlignment(
            Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter
        )
        tolerance_row.addWidget(self._bg_tolerance_slider, stretch=1)
        tolerance_row.addWidget(self._bg_tolerance_value)
        layout.addLayout(tolerance_row)

        band_row = QHBoxLayout()
        band_row.setSpacing(10)
        band_row.addWidget(QLabel("Область от краёв (%):"))
        self._bg_band_slider = QSlider(Qt.Orientation.Horizontal)
        self._bg_band_slider.setRange(0, 100)
        self._bg_band_slider.setValue(DEFAULT_EDGE_BAND)
        self._bg_band_slider.setToolTip(
            "Насколько глубоко от краёв картинки разрешено удалять фон. "
            "Центральная область персонажа всегда защищена."
        )
        self._bg_band_slider.valueChanged.connect(self._on_bg_band_changed)
        self._bg_band_value = QLabel(f"{DEFAULT_EDGE_BAND}%")
        self._bg_band_value.setFixedWidth(48)
        self._bg_band_value.setAlignment(
            Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter
        )
        band_row.addWidget(self._bg_band_slider, stretch=1)
        band_row.addWidget(self._bg_band_value)
        layout.addLayout(band_row)

        preview_row = QHBoxLayout()
        preview_row.setSpacing(12)
        self._bg_preview = BackgroundPreviewWidget()
        self._bg_preview.color_picked.connect(self._on_bg_color_picked)
        preview_row.addWidget(self._bg_preview, alignment=Qt.AlignmentFlag.AlignTop)
        preview_hint = QLabel(
            "Пунктирная рамка показывает защищённую внутреннюю зону: внутри неё "
            "фон никогда не удаляется."
        )
        preview_hint.setWordWrap(True)
        preview_hint.setStyleSheet(
            "color: #94A3B8; font-size: 12px; background: transparent;"
        )
        preview_row.addWidget(preview_hint, stretch=1)
        layout.addLayout(preview_row)

        # Задержка, чтобы перетаскивание ползунков не пересчитывало пиксели на каждом шаге
        self._bg_apply_timer = QTimer(self)
        self._bg_apply_timer.setSingleShot(True)
        self._bg_apply_timer.setInterval(160)
        self._bg_apply_timer.timeout.connect(self._apply_background_settings)

        return group

    # --- Блок 3: Системный промпт (характер) ---

    def _build_persona_group(self) -> QGroupBox:
        group = QGroupBox("3. Системный промпт (характер)")
        layout = QVBoxLayout(group)
        layout.setSpacing(8)

        self._system_prompt_edit = QPlainTextEdit()
        self._system_prompt_edit.setFixedHeight(92)
        self._system_prompt_edit.setPlaceholderText(
            "Опишите характер, стиль общения и специализацию вашего ИИ-помощника..."
        )
        self._system_prompt_edit.textChanged.connect(self._on_persona_changed)
        layout.addWidget(self._system_prompt_edit)

        self._grumpy_checkbox = QCheckBox(
            "Режим вредины (персонаж может слегка подёргиваться, ворчать и оттаскивать окно чата в сторону)"
        )
        self._grumpy_checkbox.toggled.connect(self._on_persona_changed)
        layout.addWidget(self._grumpy_checkbox)

        return group

    # --- Блок 4: Приватность ---

    def _build_privacy_group(self) -> QGroupBox:
        group = QGroupBox("4. Приватность")
        layout = QVBoxLayout(group)
        layout.setSpacing(6)

        row = QHBoxLayout()
        row.setSpacing(10)

        self._clipboard_checkbox = QCheckBox("Разрешить реакцию на буфер обмена")
        self._clipboard_checkbox.toggled.connect(self._on_clipboard_toggled)
        row.addWidget(self._clipboard_checkbox)
        row.addStretch(1)
        layout.addLayout(row)

        # Короткая подсказка рядом с галочкой согласно ТЗ
        privacy_hint = QLabel(
            "Программа проверяет текст локально и ничего не отправляет в ИИ, "
            "пока вы сами не нажмете на значок действия."
        )
        privacy_hint.setWordWrap(True)
        privacy_hint.setStyleSheet(
            "color: #94A3B8; font-size: 12px; padding-left: 26px; background: transparent;"
        )
        layout.addWidget(privacy_hint)

        extra_shield = QLabel(
            "Дополнительная защита: строки длиннее 20 символов без пробелов "
            "(потенциальные пароли, токены и ключи) игнорируются автоматически."
        )
        extra_shield.setWordWrap(True)
        extra_shield.setStyleSheet(
            "color: #64748B; font-size: 11px; padding-left: 26px; background: transparent;"
        )
        layout.addWidget(extra_shield)

        return group

    # --- Загрузка и сохранение значений ---

    def load_values_from_config(self) -> None:
        """Заполняет все элементы интерфейса из ConfigManager без лишних сохранений."""
        self._loading_ui = True
        try:
            api = self.config.api
            self._base_url_edit.setText(str(api.get("base_url", "https://openai.com")))
            self._api_key_edit.setText(str(api.get("api_key", "")))

            self._model_combo.clear()
            models = list(api.get("saved_models", []))
            self._model_combo.addItems(models)
            self._model_combo.setCurrentText(str(api.get("model", "")))

            self._context_spin.setValue(int(api.get("context_limit", 16) or 16))
            self._in_price_spin.setValue(float(api.get("input_price_per_1m", 0.0) or 0.0))
            self._out_price_spin.setValue(float(api.get("output_price_per_1m", 0.0) or 0.0))

            for emotion_key, _label in CONFIGURABLE_EMOTIONS:
                img_path = self.config.get_emotion_image(emotion_key)
                self._refresh_emotion_row(emotion_key, img_path)

            pet_size = int(self.config.character.get("size", BASE_PET_SIZE) or BASE_PET_SIZE)
            self._size_slider.setValue(pet_size)
            self._update_size_labels(pet_size)

            background = BackgroundSettings.from_config(self.config.background)
            self._bg_color_hex = background.key_color
            mode_index = self._bg_mode_combo.findData(background.mode)
            self._bg_mode_combo.setCurrentIndex(mode_index if mode_index >= 0 else 0)
            self._bg_tolerance_slider.setValue(background.tolerance)
            self._bg_band_slider.setValue(background.edge_band)
            self._bg_tolerance_value.setText(str(background.tolerance))
            self._bg_band_value.setText(f"{background.edge_band}%")
            self._update_bg_color_swatch(background.key_color)
            self._bg_pipette_btn.setEnabled(background.mode != MODE_NONE)
            self._bg_pipette_btn.setChecked(False)
            self._bg_preview.set_pipette_active(False)
            self._bg_preview.set_settings(background)

            self._system_prompt_edit.setPlainText(
                str(self.config.persona.get("system_prompt", ""))
            )
            self._grumpy_checkbox.setChecked(
                bool(self.config.persona.get("grumpy_mode", False))
            )

            self._clipboard_checkbox.setChecked(
                bool(self.config.privacy.get("clipboard_enabled", False))
            )
        finally:
            self._loading_ui = False

    def sync_selected_model(self, model_id: str) -> None:
        """Синхронизирует выпадающий список моделей, если модель переключили в окне чата."""
        self._loading_ui = True
        try:
            if self._model_combo.findText(model_id) == -1:
                self._model_combo.addItem(model_id)
            self._model_combo.setCurrentText(model_id)
        finally:
            self._loading_ui = False

    def _refresh_emotion_row(self, emotion_key: str, file_path: str) -> None:
        self._emotion_previews[emotion_key].set_image_path(file_path)
        if emotion_key == "idle":
            background_preview = getattr(self, "_bg_preview", None)
            if background_preview is not None:
                background_preview.set_source_path(file_path)
        label = self._emotion_path_labels[emotion_key]
        if file_path:
            label.setText(Path(file_path).name)
            label.setToolTip(file_path)
        else:
            label.setText("Встроенный векторный смайлик")
            label.setToolTip("")

    # --- Обработчики событий ---

    def _on_toggle_key_visibility(self, visible: bool) -> None:
        self._api_key_edit.setEchoMode(
            QLineEdit.EchoMode.Normal if visible else QLineEdit.EchoMode.Password
        )
        self._toggle_key_btn.setText("Скрыть" if visible else "Показать")

    def _on_api_fields_changed(self, *_args: Any) -> None:
        if self._loading_ui:
            return
        self.config.api["base_url"] = self._base_url_edit.text().strip()
        self.config.api["api_key"] = self._api_key_edit.text().strip()
        self.config.api["model"] = self._model_combo.currentText().strip()
        self.config.api["context_limit"] = self._context_spin.value()
        self.config.api["input_price_per_1m"] = round(self._in_price_spin.value(), 4)
        self.config.api["output_price_per_1m"] = round(self._out_price_spin.value(), 4)
        self.config.save()
        self.settings_changed.emit()

    def _on_add_model(self) -> None:
        model_id = self._new_model_edit.text().strip()
        if not model_id:
            return
        models = self.config.add_model(model_id)
        self._loading_ui = True
        self._model_combo.clear()
        self._model_combo.addItems(models)
        self._model_combo.setCurrentText(model_id)
        self._loading_ui = False
        self._new_model_edit.clear()
        self.settings_changed.emit()

    def _on_remove_model(self) -> None:
        current = self._model_combo.currentText().strip()
        if not current:
            return
        if len(self.config.api.get("saved_models", [])) <= 1:
            QMessageBox.information(
                self,
                "Список моделей",
                "В списке должна оставаться хотя бы одна модель.",
            )
            return
        models = self.config.remove_model(current)
        self._loading_ui = True
        self._model_combo.clear()
        self._model_combo.addItems(models)
        self._model_combo.setCurrentText(str(self.config.api.get("model", "")))
        self._loading_ui = False
        self.settings_changed.emit()

    def _on_choose_emotion_file(self, emotion_key: str) -> None:
        file_path, _ = QFileDialog.getOpenFileName(
            self,
            "Выберите изображение персонажа",
            "",
            "Изображения (*.png *.gif *.svg);;Все файлы (*.*)",
        )
        if not file_path:
            return
        self.config.set_emotion_image(emotion_key, file_path)
        self._refresh_emotion_row(emotion_key, file_path)
        self.settings_changed.emit()

    def _on_reset_emotion_file(self, emotion_key: str) -> None:
        self.config.set_emotion_image(emotion_key, "")
        self._refresh_emotion_row(emotion_key, "")
        self.settings_changed.emit()

    def _on_size_changed(self, value: int) -> None:
        self._update_size_labels(value)
        if self._loading_ui:
            return
        self.config.character["size"] = value
        self.config.save()
        self.settings_changed.emit()

    def _update_size_labels(self, value: int) -> None:
        """Показывает размер в кратности (1.0x, 1.5x) и обновляет живой предпросмотр."""
        multiplier = value / float(BASE_PET_SIZE)
        self._size_value_lbl.setText(f"{multiplier:.1f}x")
        self._size_value_lbl.setToolTip(f"{value} px")
        self._size_preview.set_size(value)

    # --- Обработчики настроек фона ---

    def _current_background_settings(self) -> BackgroundSettings:
        return BackgroundSettings(
            mode=str(self._bg_mode_combo.currentData() or MODE_AUTO),
            key_color=self._bg_color_hex,
            tolerance=int(self._bg_tolerance_slider.value()),
            edge_band=int(self._bg_band_slider.value()),
        )

    def _update_bg_color_swatch(self, color_hex: str) -> None:
        self._bg_color_swatch.setStyleSheet(
            f"background-color: {color_hex}; border: 1px solid #2A354D; "
            "border-radius: 6px;"
        )
        self._bg_color_hex_lbl.setText(color_hex)

    def _apply_background_settings(self) -> None:
        """Сохраняет настройки фона и обновляет предпросмотры и оверлей."""
        settings = self._current_background_settings()
        self._bg_preview.set_settings(settings)
        if self._loading_ui:
            return
        self.config.set_background(settings.to_config())
        self._refresh_all_emotion_previews()
        self.settings_changed.emit()

    def _refresh_all_emotion_previews(self) -> None:
        for emotion_key, _label in CONFIGURABLE_EMOTIONS:
            self._refresh_emotion_row(
                emotion_key, self.config.get_emotion_image(emotion_key)
            )
        pet_size = int(self.config.character.get("size", BASE_PET_SIZE) or BASE_PET_SIZE)
        self._size_preview.set_size(pet_size)

    def _on_bg_mode_changed(self, _index: int) -> None:
        mode = str(self._bg_mode_combo.currentData() or MODE_AUTO)
        self._bg_pipette_btn.setEnabled(mode != MODE_NONE)
        if mode == MODE_NONE:
            self._bg_pipette_btn.setChecked(False)
        self._bg_preview.set_pipette_active(self._bg_pipette_btn.isChecked())
        self._apply_background_settings()

    def _on_bg_pipette_toggled(self, checked: bool) -> None:
        self._bg_preview.set_pipette_active(checked)

    def _on_bg_color_picked(self, color: QColor) -> None:
        if not color.isValid():
            return
        self._bg_color_hex = color.name(QColor.NameFormat.HexRgb).upper()
        self._update_bg_color_swatch(self._bg_color_hex)
        self._bg_pipette_btn.setChecked(False)

        # Выбор цвета пипеткой переводит обработку в ручной режим
        manual_index = self._bg_mode_combo.findData(MODE_MANUAL)
        if manual_index >= 0 and self._bg_mode_combo.currentIndex() != manual_index:
            self._bg_mode_combo.setCurrentIndex(manual_index)
        self._apply_background_settings()

    def _on_bg_tolerance_changed(self, value: int) -> None:
        self._bg_tolerance_value.setText(str(value))
        if self._loading_ui:
            return
        self._bg_preview.set_settings(
            self._current_background_settings(), recompute=False
        )
        self._bg_apply_timer.start()

    def _on_bg_band_changed(self, value: int) -> None:
        self._bg_band_value.setText(f"{value}%")
        if self._loading_ui:
            return
        # Рамку защищённой зоны обновляем сразу, пиксели — после короткой паузы
        self._bg_preview.set_settings(
            self._current_background_settings(), recompute=False
        )
        self._bg_apply_timer.start()

    def _on_persona_changed(self, *_args: Any) -> None:
        if self._loading_ui:
            return
        self.config.persona["system_prompt"] = self._system_prompt_edit.toPlainText()
        self.config.persona["grumpy_mode"] = self._grumpy_checkbox.isChecked()
        self.config.save()
        self.settings_changed.emit()

    def _on_clipboard_toggled(self, checked: bool) -> None:
        """
        Обрабатывает включение реакции на буфер обмена.
        При первом включении обязательно показывает предупреждение о безопасности.
        """
        if self._loading_ui:
            return

        if checked and not bool(
            self.config.privacy.get("clipboard_consent_acknowledged", False)
        ):
            answer = QMessageBox.warning(
                self,
                "Предупреждение о безопасности — Буфер обмена",
                (
                    "Вы включаете локальное отслеживание буфера обмена.\n\n"
                    "Помните, что в буфере обмена могут временно находиться пароли, "
                    "токены или личные данные.\n\n"
                    "Меры защиты в Glebus AI-Agent:\n"
                    "• Проверка выполняется строго локально на вашем ПК.\n"
                    "• Строки длиннее 20 символов без пробелов (пароли/ключи) игнорируются.\n"
                    "• Текст НИКОГДА не отправляется в ИИ без вашего явного клика "
                    "по значку лампочки и кнопке подтверждения в чате.\n\n"
                    "Разрешить реакцию на буфер обмена?"
                ),
                QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No,
                QMessageBox.StandardButton.No,
            )

            if answer != QMessageBox.StandardButton.Yes:
                self._loading_ui = True
                self._clipboard_checkbox.setChecked(False)
                self._loading_ui = False
                return

            self.config.privacy["clipboard_consent_acknowledged"] = True

        self.config.privacy["clipboard_enabled"] = checked
        self.config.save()
        self.settings_changed.emit()

    def _on_launch_clicked(self) -> None:
        self.config.save()
        self.launch_pet_requested.emit()

    def closeEvent(self, event: QCloseEvent) -> None:  # noqa: N802
        """Если помощник уже запущен, сворачиваем Хаб в системный трей вместо закрытия."""
        if self._minimize_to_tray_on_close:
            event.ignore()
            self.hide()
            return
        event.accept()
        self.exit_requested.emit()
