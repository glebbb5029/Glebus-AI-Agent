"""
Модуль оверлея персонажа на рабочем столе (Desktop AI Pet).

Отвечает за:
- Прозрачное окно поверх всех окон без системных рамок (FramelessWindowHint,
  WindowStaysOnTopHint, WA_TranslucentBackground);
- Поддержку пользовательских изображений (PNG, анимированные GIF, векторные SVG)
  и встроенного векторного смайлика, отрисованного средствами QPainter;
- Свободное перетаскивание мышкой с реакцией (эмоция удивления/недовольства);
- Появление кликабельного значка «лампочки» на 5 секунд при копировании
  безопасного текста в буфер обмена;
- «Режим вредины» (подёргивания, ворчливые реплики и оттаскивание окна чата).
"""

from __future__ import annotations

import math
import random
import time
from pathlib import Path
from typing import Any

from PyQt6.QtCore import QPoint, QPointF, QRect, QRectF, QSize, Qt, QTimer, pyqtSignal
from PyQt6.QtGui import (
    QAction,
    QBrush,
    QColor,
    QCursor,
    QFont,
    QGuiApplication,
    QIcon,
    QMouseEvent,
    QMovie,
    QPainter,
    QPainterPath,
    QPaintEvent,
    QPen,
    QPixmap,
    QRadialGradient,
    QShowEvent,
)
from PyQt6.QtWidgets import QApplication, QMenu, QWidget

try:
    from PyQt6.QtSvg import QSvgRenderer
except ImportError:  # pragma: no cover - запасной вариант для минимальных сборок Qt
    QSvgRenderer = None  # type: ignore[assignment]

from bg_removal import MODE_NONE, BackgroundSettings, apply_to_pixmap
from config import (
    ConfigManager,
    EMOTION_ANGRY,
    EMOTION_DRAG,
    EMOTION_HAPPY,
    EMOTION_IDLE,
    EMOTION_THINKING,
)

# Набор ворчливых фраз для «Режима вредины»
GRUMPY_PHRASES: tuple[str, ...] = (
    "Опять работать заставляешь...",
    "Не тычь в меня мышкой!",
    "Я вообще-то отдыхал!",
    "Чат слишком близко, подвину-ка я его...",
    "Хоть бы спасибо сказал...",
    "Сколько можно открывать вкладки?",
    "Хмф. Скучно тут с тобой.",
)


def draw_default_mascot(
    painter: QPainter,
    rect: QRectF,
    emotion: str = EMOTION_IDLE,
    phase: float = 0.0,
    is_blinking: bool = False,
) -> None:
    """
    Отрисовывает встроенного векторного персонажа-смайлика с выразительными эмоциями.
    Используется и в оверлее на рабочем столе, и в окне предпросмотра настроек (Хабе).
    """
    painter.save()
    painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)

    cx = rect.center().x()
    cy = rect.center().y()
    radius = min(rect.width(), rect.height()) * 0.42

    # Лёгкое вертикальное «дыхание» или покачивание
    bob_offset = math.sin(phase) * (radius * 0.04)
    if emotion == EMOTION_HAPPY:
        bob_offset = -abs(math.sin(phase * 1.8)) * (radius * 0.08)
    elif emotion == EMOTION_ANGRY:
        cx += math.sin(phase * 8.0) * (radius * 0.03)
    cy += bob_offset

    # Мягкая тень под персонажем
    shadow_rect = QRectF(
        cx - radius * 0.72,
        rect.bottom() - radius * 0.24,
        radius * 1.44,
        radius * 0.22,
    )
    painter.setPen(Qt.PenStyle.NoPen)
    painter.setBrush(QColor(10, 14, 24, 95))
    painter.drawEllipse(shadow_rect)

    # Палитра тела персонажа зависит от текущей эмоции
    palette_map: dict[str, tuple[QColor, QColor, QColor]] = {
        EMOTION_IDLE: (QColor("#5EEAD4"), QColor("#0EA5E9"), QColor("#0369A1")),
        EMOTION_THINKING: (QColor("#93C5FD"), QColor("#3B82F6"), QColor("#1D4ED8")),
        EMOTION_HAPPY: (QColor("#FDE047"), QColor("#F59E0B"), QColor("#B45309")),
        EMOTION_ANGRY: (QColor("#FCA5A5"), QColor("#EF4444"), QColor("#991B1B")),
        EMOTION_DRAG: (QColor("#FDBA74"), QColor("#F97316"), QColor("#9A3412")),
    }
    top_col, mid_col, border_col = palette_map.get(emotion, palette_map[EMOTION_IDLE])

    # Небольшие «ушки-антенны» для узнаваемого силуэта ИИ-питомца
    ear_pen = QPen(border_col, max(2.0, radius * 0.065), Qt.PenStyle.SolidLine)
    ear_pen.setCapStyle(Qt.PenCapStyle.RoundCap)
    painter.setPen(ear_pen)
    antenna_top = QPointF(cx, cy - radius * 1.24)
    painter.drawLine(QPointF(cx, cy - radius * 0.92), antenna_top)
    painter.setBrush(top_col)
    painter.drawEllipse(antenna_top, radius * 0.11, radius * 0.11)

    # Основное круглое тело с объёмным радиальным градиентом
    body_grad = QRadialGradient(
        QPointF(cx - radius * 0.28, cy - radius * 0.32),
        radius * 1.35,
    )
    body_grad.setColorAt(0.0, top_col)
    body_grad.setColorAt(0.65, mid_col)
    body_grad.setColorAt(1.0, border_col)

    painter.setPen(QPen(border_col, max(2.0, radius * 0.06)))
    painter.setBrush(QBrush(body_grad))
    painter.drawEllipse(QPointF(cx, cy), radius, radius * 0.94)

    # Внутренний «экранчик» лица для аккуратного контраста мимики
    face_w = radius * 1.44
    face_h = radius * 1.06
    face_rect = QRectF(cx - face_w / 2, cy - face_h * 0.44, face_w, face_h)
    painter.setPen(QPen(QColor(255, 255, 255, 55), max(1.2, radius * 0.03)))
    painter.setBrush(QColor(15, 23, 42, 230))
    painter.drawRoundedRect(face_rect, radius * 0.42, radius * 0.42)

    # Лёгкий верхний блик на корпусе
    highlight_rect = QRectF(
        cx - radius * 0.45,
        cy - radius * 0.80,
        radius * 0.90,
        radius * 0.24,
    )
    painter.setPen(Qt.PenStyle.NoPen)
    painter.setBrush(QColor(255, 255, 255, 75))
    painter.drawEllipse(highlight_rect)

    # Цвет свечения глаз и рта на тёмном экране лица
    glow_color = QColor("#E2E8F0")
    if emotion == EMOTION_HAPPY:
        glow_color = QColor("#FEF08A")
    elif emotion == EMOTION_ANGRY:
        glow_color = QColor("#FCA5A5")
    elif emotion == EMOTION_THINKING:
        glow_color = QColor("#93C5FD")
    elif emotion == EMOTION_DRAG:
        glow_color = QColor("#FDBA74")

    eye_dx = radius * 0.31
    eye_y = cy - radius * 0.04
    eye_r = radius * 0.13
    stroke_w = max(2.2, radius * 0.075)

    feature_pen = QPen(glow_color, stroke_w)
    feature_pen.setCapStyle(Qt.PenCapStyle.RoundCap)
    feature_pen.setJoinStyle(Qt.PenJoinStyle.RoundJoin)

    # Румянец для добрых/радостных состояний
    if emotion in (EMOTION_IDLE, EMOTION_HAPPY):
        blush_alpha = 125 if emotion == EMOTION_HAPPY else 70
        painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(QColor(244, 114, 182, blush_alpha))
        painter.drawEllipse(
            QPointF(cx - radius * 0.46, cy + radius * 0.14),
            radius * 0.12,
            radius * 0.07,
        )
        painter.drawEllipse(
            QPointF(cx + radius * 0.46, cy + radius * 0.14),
            radius * 0.12,
            radius * 0.07,
        )

    # --- Отрисовка глаз и рта по текущей эмоции ---
    if emotion == EMOTION_HAPPY:
        # Радостные дугообразные глаза (^ ^)
        painter.setPen(feature_pen)
        painter.setBrush(Qt.BrushStyle.NoBrush)
        for sign in (-1, 1):
            ex = cx + sign * eye_dx
            path = QPainterPath()
            path.moveTo(ex - eye_r, eye_y + eye_r * 0.25)
            path.quadTo(ex, eye_y - eye_r * 1.15, ex + eye_r, eye_y + eye_r * 0.25)
            painter.drawPath(path)

        # Широкая улыбка
        mouth = QPainterPath()
        mouth.moveTo(cx - radius * 0.26, cy + radius * 0.17)
        mouth.quadTo(cx, cy + radius * 0.46, cx + radius * 0.26, cy + radius * 0.17)
        painter.drawPath(mouth)

    elif emotion == EMOTION_ANGRY:
        # Прищуренные сердитые глаза и нахмуренные брови
        painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(glow_color)
        for sign in (-1, 1):
            ex = cx + sign * eye_dx
            painter.drawEllipse(QPointF(ex, eye_y + eye_r * 0.2), eye_r * 0.85, eye_r * 0.72)

        painter.setPen(feature_pen)
        painter.drawLine(
            QPointF(cx - eye_dx - eye_r, eye_y - eye_r * 1.05),
            QPointF(cx - eye_dx + eye_r * 0.9, eye_y - eye_r * 0.25),
        )
        painter.drawLine(
            QPointF(cx + eye_dx + eye_r, eye_y - eye_r * 1.05),
            QPointF(cx + eye_dx - eye_r * 0.9, eye_y - eye_r * 0.25),
        )

        # Недовольный опущенный рот
        mouth = QPainterPath()
        mouth.moveTo(cx - radius * 0.22, cy + radius * 0.34)
        mouth.quadTo(cx, cy + radius * 0.16, cx + radius * 0.22, cy + radius * 0.34)
        painter.drawPath(mouth)

    elif emotion == EMOTION_THINKING:
        # Глаза слегка отведены вверх-вправо + пульсирующие точки размышления
        look_x = math.sin(phase * 1.5) * (eye_r * 0.35)
        painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(glow_color)
        for sign in (-1, 1):
            ex = cx + sign * eye_dx + look_x
            painter.drawEllipse(QPointF(ex, eye_y - eye_r * 0.25), eye_r * 0.88, eye_r * 0.95)

        # Задумчивый маленький рот «о»
        painter.setPen(feature_pen)
        painter.setBrush(Qt.BrushStyle.NoBrush)
        painter.drawEllipse(
            QPointF(cx + radius * 0.06, cy + radius * 0.25),
            radius * 0.08,
            radius * 0.065,
        )

        # Три анимированные точки «думает...» рядом с антенной
        painter.setPen(Qt.PenStyle.NoPen)
        for i in range(3):
            pulse = 0.55 + 0.45 * math.sin(phase * 3.0 - i * 0.9)
            dot_col = QColor(glow_color)
            dot_col.setAlpha(int(110 + 145 * pulse))
            painter.setBrush(dot_col)
            dx = cx + radius * (0.48 + i * 0.20)
            dy = cy - radius * (0.78 + i * 0.14)
            painter.drawEllipse(QPointF(dx, dy), radius * (0.06 + i * 0.015), radius * (0.06 + i * 0.015))

    elif emotion == EMOTION_DRAG:
        # Удивлённые/недовольные глаза (O O) при перетаскивании мышкой
        painter.setPen(feature_pen)
        painter.setBrush(Qt.BrushStyle.NoBrush)
        for sign in (-1, 1):
            ex = cx + sign * eye_dx
            painter.drawEllipse(QPointF(ex, eye_y), eye_r * 1.05, eye_r * 1.15)
            painter.setBrush(glow_color)
            painter.drawEllipse(QPointF(ex, eye_y), eye_r * 0.35, eye_r * 0.35)
            painter.setBrush(Qt.BrushStyle.NoBrush)

        # Волнистый испуганно-недовольный рот
        mouth = QPainterPath()
        mouth.moveTo(cx - radius * 0.22, cy + radius * 0.28)
        mouth.cubicTo(
            cx - radius * 0.08,
            cy + radius * 0.16,
            cx + radius * 0.08,
            cy + radius * 0.40,
            cx + radius * 0.22,
            cy + radius * 0.24,
        )
        painter.drawPath(mouth)

    else:
        # Обычное состояние (Idle): выразительные глаза с периодическим морганием
        if is_blinking:
            painter.setPen(feature_pen)
            for sign in (-1, 1):
                ex = cx + sign * eye_dx
                painter.drawLine(
                    QPointF(ex - eye_r, eye_y),
                    QPointF(ex + eye_r, eye_y),
                )
        else:
            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(glow_color)
            for sign in (-1, 1):
                ex = cx + sign * eye_dx
                painter.drawEllipse(QPointF(ex, eye_y), eye_r * 0.92, eye_r * 1.02)
                # Маленький белый блик в глазу
                painter.setBrush(QColor("#FFFFFF"))
                painter.drawEllipse(
                    QPointF(ex - eye_r * 0.28, eye_y - eye_r * 0.32),
                    eye_r * 0.28,
                    eye_r * 0.28,
                )
                painter.setBrush(glow_color)

        # Дружелюбная мягкая улыбка
        painter.setPen(feature_pen)
        painter.setBrush(Qt.BrushStyle.NoBrush)
        mouth = QPainterPath()
        mouth.moveTo(cx - radius * 0.20, cy + radius * 0.21)
        mouth.quadTo(cx, cy + radius * 0.36, cx + radius * 0.20, cy + radius * 0.21)
        painter.drawPath(mouth)

    painter.restore()


def create_app_icon(size: int = 64) -> QIcon:
    """Генерирует векторную иконку приложения для системного трея и заголовков окон."""
    pixmap = QPixmap(size, size)
    pixmap.fill(Qt.GlobalColor.transparent)
    painter = QPainter(pixmap)
    draw_default_mascot(
        painter,
        QRectF(2, 2, size - 4, size - 4),
        emotion=EMOTION_IDLE,
        phase=0.0,
        is_blinking=False,
    )
    painter.end()
    return QIcon(pixmap)


class PetOverlay(QWidget):
    """
    Прозрачное окно персонажа, постоянно находящееся поверх остальных окон Windows.

    Сигналы:
    - clicked(): пользователь кликнул по персонажу (открыть/скрыть окно чата);
    - clipboard_action_requested(str): пользователь кликнул по значку «лампочки» над персонажем;
    - position_changed(QPoint): персонаж был перемещён (обновить позицию окна чата);
    - open_hub_requested(): открыть главное окно настроек (Хаб);
    - quit_requested(): завершить работу приложения;
    - grumpy_nudge_chat_requested(): в «Режиме вредины» слегка оттащить окно чата в сторону.
    """

    clicked = pyqtSignal()
    clipboard_action_requested = pyqtSignal(str)
    position_changed = pyqtSignal(QPoint)
    open_hub_requested = pyqtSignal()
    quit_requested = pyqtSignal()
    grumpy_nudge_chat_requested = pyqtSignal()

    # Базовый размер персонажа (1.0x) и допустимый диапазон ползунка в Хабе
    BASE_PET_SIZE = 160
    MIN_PET_SIZE = 80
    MAX_PET_SIZE = 350

    # Запас невидимых отступов (40% от спрайта), чтобы при наклоне не обрезались уши/волосы
    PADDING_RATIO = 0.40
    MIN_SIDE_PADDING = 48
    MIN_TOP_PADDING = 58
    MIN_BOTTOM_PADDING = 36

    # Точка захвата (макушка / между ушами: x = center, y = top + 0.15 * height)
    GRAB_PIVOT_Y_RATIO = 0.15

    # Физика маятника (~60 FPS) и порог резкого броска (пикселей/сек)
    PHYSICS_INTERVAL_MS = 16
    THROW_SPEED_THRESHOLD = 1100.0
    EMOTION_RESET_MS = 2000

    def __init__(self, config: ConfigManager, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.config = config
        self._pet_size: int = self.BASE_PET_SIZE

        # Настройка прозрачного окна без рамок поверх всех окон
        self.setWindowFlags(
            Qt.WindowType.FramelessWindowHint
            | Qt.WindowType.WindowStaysOnTopHint
            | Qt.WindowType.Tool
        )
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)
        self.setMouseTracking(True)

        self._emotion: str = EMOTION_IDLE
        self._emotion_before_drag: str = EMOTION_IDLE
        self._phase: float = 0.0
        self._is_blinking: bool = False

        # Оригинальные несжатые ресурсы пользовательской картинки (PNG / GIF / SVG)
        self._original_pixmap: QPixmap | None = None
        self._scaled_pixmap_cache: QPixmap | None = None
        self._scaled_cache_key: tuple[int, int, float] | None = None
        self._movie: QMovie | None = None
        self._svg_renderer: Any = None
        # Кэш кадров GIF с уже удалённым фоном (ключ — cacheKey исходного кадра)
        self._bg_cache: dict[int, QPixmap] = {}

        # Состояние перетаскивания мышью и физика пружинного маятника (~60 FPS)
        self._dragging: bool = False
        self._press_global_pos: QPoint = QPoint()
        self._press_window_pos: QPoint = QPoint()
        self._drag_moved: bool = False
        self._last_cursor_global: QPointF = QPointF()
        self._last_cursor_time: float = 0.0
        self._cursor_vx: float = 0.0
        self._cursor_vy: float = 0.0
        self._prev_cursor_vx: float = 0.0
        self._last_release_speed: float = 0.0
        self._pendulum_angle: float = 0.0
        self._pendulum_angular_vel: float = 0.0
        self._last_physics_time: float = time.monotonic()

        self._physics_timer = QTimer(self)
        self._physics_timer.setInterval(self.PHYSICS_INTERVAL_MS)
        self._physics_timer.timeout.connect(self._on_physics_tick)

        # Таймер автоматического возврата эмоции в спокойное состояние IDLE (2 сек)
        self._emotion_reset_timer = QTimer(self)
        self._emotion_reset_timer.setSingleShot(True)
        self._emotion_reset_timer.timeout.connect(self._on_emotion_reset_timeout)

        # Состояние значка «лампочки» (реакция на буфер обмена на 5 секунд)
        self._clipboard_text: str = ""
        self._bulb_visible: bool = False
        self._bulb_timer = QTimer(self)
        self._bulb_timer.setSingleShot(True)
        self._bulb_timer.timeout.connect(self._hide_clipboard_hint)

        # Состояние всплывающего облачка ворчания («Режим вредины»)
        self._grumble_text: str = ""
        self._grumble_hide_timer = QTimer(self)
        self._grumble_hide_timer.setSingleShot(True)
        self._grumble_hide_timer.timeout.connect(self._clear_grumble)

        # Плавная анимация дыхания и эффектов (~25 FPS, минимальная нагрузка на CPU)
        self._anim_timer = QTimer(self)
        self._anim_timer.setInterval(40)
        self._anim_timer.timeout.connect(self._on_anim_tick)
        self._anim_timer.start()

        # Периодическое моргание встроенного смайлика
        self._blink_timer = QTimer(self)
        self._blink_timer.timeout.connect(self._trigger_blink)
        self._blink_timer.start(3800)

        # Таймер капризов «Режима вредины»
        self._grumpy_timer = QTimer(self)
        self._grumpy_timer.timeout.connect(self._on_grumpy_tick)
        self._grumpy_timer.start(14000)

        # Кратковременное подёргивание (shake) для режима вредины
        self._twitch_steps_left: int = 0
        self._twitch_origin: QPoint | None = None
        self._twitch_timer = QTimer(self)
        self._twitch_timer.setInterval(45)
        self._twitch_timer.timeout.connect(self._on_twitch_step)

        self.apply_config()
        self._restore_initial_position()

    def apply_config(self) -> None:
        """Применяет изменения настроек размера, картинок и режима вредины."""
        pet_size = int(
            self.config.character.get("size", self.BASE_PET_SIZE) or self.BASE_PET_SIZE
        )
        pet_size = max(self.MIN_PET_SIZE, min(self.MAX_PET_SIZE, pet_size))
        self._pet_size = pet_size

        self._apply_window_size()
        self._clamp_to_screen()

        # Настройки фона могли измениться — сбрасываем кэш кадров
        self._bg_cache.clear()

        # Перезагружаем графику для текущей эмоции
        self._load_media_for_emotion(self._emotion)
        self.update()
        # Сообщаем подписчикам (пузырь раздумий), что визуальные границы спрайта изменились
        self.position_changed.emit(self.pos())

    def _side_padding(self) -> int:
        return max(self.MIN_SIDE_PADDING, int(round(self._pet_size * self.PADDING_RATIO)))

    def _top_padding(self) -> int:
        return max(self.MIN_TOP_PADDING, int(round(self._pet_size * self.PADDING_RATIO)))

    def _bottom_padding(self) -> int:
        return max(
            self.MIN_BOTTOM_PADDING, int(round(self._pet_size * (self.PADDING_RATIO * 0.85)))
        )

    def _apply_window_size(self) -> None:
        """
        Жёстко фиксирует размер окна оверлея под выбранный размер персонажа
        с запасом ~40% вокруг спрайта для вращения маятника без обрезания краёв.

        На Windows 10 прозрачное окно без layout может схлопнуться в 1 пиксель,
        поэтому размер задаётся одновременно через setFixedSize, resize и adjustSize.
        """
        total_w = self._pet_size + self._side_padding() * 2
        total_h = self._pet_size + self._top_padding() + self._bottom_padding()
        target = QSize(total_w, total_h)
        self.setMinimumSize(target)
        self.setMaximumSize(target)
        self.setFixedSize(target)
        self.resize(target)
        self.adjustSize()
        self._scaled_pixmap_cache = None
        self._scaled_cache_key = None

    def showEvent(self, event: QShowEvent) -> None:  # noqa: N802
        """Повторно фиксирует размер при показе окна (защита от схлопывания на Windows)."""
        super().showEvent(event)
        self._apply_window_size()

    def _clamp_to_screen(self) -> None:
        """Не даёт окну уйти за границы экрана после изменения размера персонажа."""
        screen = QGuiApplication.primaryScreen()
        if not screen:
            return
        avail = screen.availableGeometry()
        x = max(avail.left(), min(self.x(), avail.right() - self.width()))
        y = max(avail.top(), min(self.y(), avail.bottom() - self.height()))
        if (x, y) != (self.x(), self.y()):
            self.move(x, y)
            self.position_changed.emit(self.pos())

    def _restore_initial_position(self) -> None:
        """Восстанавливает сохранённую позицию или ставит персонажа в правый нижний угол."""
        screen = QGuiApplication.primaryScreen()
        if not screen:
            return
        avail = screen.availableGeometry()

        saved_x = self.config.character.get("pos_x")
        saved_y = self.config.character.get("pos_y")

        if isinstance(saved_x, int) and isinstance(saved_y, int):
            x = max(avail.left(), min(saved_x, avail.right() - self.width()))
            y = max(avail.top(), min(saved_y, avail.bottom() - self.height()))
            self.move(x, y)
        else:
            x = avail.right() - self.width() - 28
            y = avail.bottom() - self.height() - 28
            self.move(x, y)

    def reset_position(self) -> None:
        """Возвращает персонажа в правый нижний угол основного экрана."""
        self.config.character["pos_x"] = None
        self.config.character["pos_y"] = None
        self.config.save()
        self._restore_initial_position()
        self.position_changed.emit(self.pos())

    def pet_visual_rect(self) -> QRectF:
        """Возвращает прямоугольник тела персонажа внутри окна оверлея."""
        pet = self._pet_size
        if pet <= 0:
            pet = max(self.MIN_PET_SIZE, min(self.width(), self.height()))
        return QRectF(
            self._side_padding(),
            self._top_padding(),
            pet,
            pet,
        )

    def pet_grab_pivot(self) -> QPointF:
        """Точка захвата за макушку (x = центр, y = 15% от верхнего края спрайта)."""
        rect = self.pet_visual_rect()
        return QPointF(
            rect.center().x(),
            rect.top() + rect.height() * self.GRAB_PIVOT_Y_RATIO,
        )

    def pet_global_rect(self) -> QRect:
        """
        Возвращает реальные визуальные границы спрайта персонажа в глобальных
        координатах экрана (без прозрачных отступов окна оверлея).
        """
        local = self.pet_visual_rect()
        top_left = self.mapToGlobal(local.topLeft().toPoint())
        return QRect(top_left, QSize(int(local.width()), int(local.height())))

    def bulb_rect(self) -> QRectF:
        """Возвращает прямоугольник кликабельного значка «лампочки» над персонажем."""
        size = 38.0
        pet_rect = self.pet_visual_rect()
        cx = pet_rect.center().x()
        top_y = max(6.0, pet_rect.top() - size - 8.0)
        return QRectF(cx - size / 2.0, top_y, size, size)

    def set_emotion(self, emotion: str, auto_reset_ms: int | None = None) -> None:
        """
        Меняет текущую эмоцию персонажа и обновляет отображаемую графику.

        Для временных эмоций (HAPPY, ANGRY и т.д.) автоматически запускает таймер
        возврата в IDLE через 2 секунды. Любой новый вызов set_emotion сбрасывает
        предыдущий таймер.
        """
        self._emotion_reset_timer.stop()

        need_reload = emotion != self._emotion or not (
            self._original_pixmap is not None
            or self._movie is not None
            or self._svg_renderer is not None
            or not self._resolve_image_path(emotion)
        )
        if need_reload:
            self._emotion = emotion
            # Если для эмоции нет картинки (или файл повреждён), спрайт остаётся прежним
            self._load_media_for_emotion(emotion)
            self.update()

        if emotion not in (EMOTION_IDLE, EMOTION_THINKING, EMOTION_DRAG):
            delay = self.EMOTION_RESET_MS if auto_reset_ms is None else auto_reset_ms
            if delay > 0:
                self._emotion_reset_timer.start(delay)

    def _on_emotion_reset_timeout(self) -> None:
        """Плавно возвращает персонажа в спокойное состояние IDLE по таймеру."""
        if not self._dragging and self._emotion != EMOTION_THINKING:
            self.set_emotion(EMOTION_IDLE, auto_reset_ms=0)

    def current_emotion(self) -> str:
        return self._emotion

    def _resolve_image_path(self, emotion: str) -> str:
        """
        Подбирает путь к пользовательской картинке для эмоции.
        Для состояния перетаскивания (drag), если не задана своя картинка,
        используется картинка Angry (если загружена) либо встроенный смайлик удивления.
        """
        if emotion == EMOTION_DRAG:
            angry_path = self.config.get_emotion_image(EMOTION_ANGRY)
            return angry_path
        return self.config.get_emotion_image(emotion)

    def _clear_media(self) -> None:
        """Освобождает текущий QMovie / QPixmap / QSvgRenderer."""
        if self._movie is not None:
            self._movie.stop()
            self._movie.deleteLater()
            self._movie = None
        self._original_pixmap = None
        self._scaled_pixmap_cache = None
        self._scaled_cache_key = None
        self._svg_renderer = None
        self._bg_cache.clear()

    def _load_media_for_emotion(self, emotion: str) -> bool:
        """
        Загружает оригинальный несжатый PNG, GIF или SVG для указанной эмоции.

        Возвращает True только если графика успешно загружена. При отсутствии или
        повреждении файла текущий спрайт НЕ очищается — персонаж остаётся видимым
        в прежней эмоции (например, IDLE), а не исчезает с рабочего стола.
        """
        path_str = self._resolve_image_path(emotion)
        if not path_str:
            return False

        path = Path(path_str)
        if not path.is_file():
            return False

        suffix = path.suffix.lower()
        if suffix == ".gif":
            # Не вызываем setScaledSize на QMovie, чтобы currentPixmap() всегда
            # возвращал исходный несжатый кадр, а масштабирование шло от оригинала.
            movie = QMovie(str(path))
            if not movie.isValid():
                return False
            self._clear_media()
            movie.frameChanged.connect(self.update)
            movie.start()
            self._movie = movie
            return True

        if suffix == ".svg" and QSvgRenderer is not None:
            renderer = QSvgRenderer(str(path))
            if not renderer.isValid():
                return False
            self._clear_media()
            self._svg_renderer = renderer
            return True

        pixmap = QPixmap(str(path))
        if pixmap.isNull():
            return False
        self._clear_media()
        self._original_pixmap = self._apply_background(pixmap)
        return True

    def _apply_background(self, pixmap: QPixmap) -> QPixmap:
        """
        Удаляет фон у кадра согласно настройкам из Хаба.

        Результат кэшируется по cacheKey кадра, чтобы анимация GIF не
        пересчитывала заливку на каждом кадре повторно.
        """
        if pixmap.isNull():
            return pixmap

        settings = BackgroundSettings.from_config(self.config.background)
        if settings.mode == MODE_NONE:
            return pixmap

        cache_key = pixmap.cacheKey()
        cached = self._bg_cache.get(cache_key)
        if cached is not None:
            return cached

        processed = apply_to_pixmap(pixmap, settings)
        if len(self._bg_cache) > 120:
            self._bg_cache.clear()
        self._bg_cache[cache_key] = processed
        return processed

    # --- Живые реакции на буфер обмена (лампочка на 5 секунд) ---

    def show_clipboard_hint(self, text: str) -> None:
        """
        Показывает значок «лампочки» над персонажем на 5 секунд.
        Никакие данные в этот момент по сети не отправляются.
        """
        self._clipboard_text = text
        self._bulb_visible = True
        self._grumble_text = ""
        self._bulb_timer.start(5000)
        self.update()

    def _hide_clipboard_hint(self) -> None:
        self._bulb_visible = False
        self._clipboard_text = ""
        self.update()

    # --- Анимация, моргание и «Режим вредины» ---

    def _on_anim_tick(self) -> None:
        self._phase = (self._phase + 0.14) % (math.tau * 100)
        # Обновляем кадр, если рисуется встроенный векторный смайлик или видна лампочка
        if (
            self._original_pixmap is None
            and self._movie is None
            and self._svg_renderer is None
        ) or self._bulb_visible:
            self.update()

    def _trigger_blink(self) -> None:
        if self._emotion != EMOTION_IDLE or self._dragging:
            return
        self._is_blinking = True
        self.update()
        QTimer.singleShot(140, self._end_blink)

    def _end_blink(self) -> None:
        self._is_blinking = False
        self.update()

    def _on_grumpy_tick(self) -> None:
        """Периодические шалости, когда включён «Режим вредины»."""
        if not self.isVisible() or self._dragging:
            return
        if not bool(self.config.persona.get("grumpy_mode", False)):
            return
        if self._emotion == EMOTION_THINKING or self._bulb_visible:
            return

        # Случайно выбираем шалость: подёргивание, ворчание или толчок окна чата
        action = random.choice(["twitch", "grumble", "nudge", "none"])
        if action == "twitch":
            self._start_twitch()
        elif action == "grumble":
            self.show_grumble(random.choice(GRUMPY_PHRASES))
            self._start_twitch()
        elif action == "nudge":
            self.show_grumble("Чат мешает, подвину его!")
            self._start_twitch()
            self.grumpy_nudge_chat_requested.emit()

    def show_grumble(self, message: str, duration_ms: int = 3600) -> None:
        """Показывает небольшое облачко ворчания над персонажем."""
        if self._bulb_visible:
            return
        self._grumble_text = message
        self._grumble_hide_timer.start(duration_ms)
        self.update()

    def _clear_grumble(self) -> None:
        self._grumble_text = ""
        self.update()

    def _start_twitch(self) -> None:
        """Слегка подёргивает персонажа на рабочем столе (эффект вредины)."""
        if self._dragging or self._twitch_steps_left > 0:
            return
        self._twitch_origin = self.pos()
        self._twitch_steps_left = 8
        self._twitch_timer.start()

    def _on_twitch_step(self) -> None:
        if self._twitch_origin is None or self._dragging:
            self._twitch_timer.stop()
            self._twitch_steps_left = 0
            return

        if self._twitch_steps_left <= 1:
            self.move(self._twitch_origin)
            self._twitch_origin = None
            self._twitch_steps_left = 0
            self._twitch_timer.stop()
            return

        dx = random.randint(-5, 5)
        dy = random.randint(-3, 3)
        self.move(self._twitch_origin.x() + dx, self._twitch_origin.y() + dy)
        self._twitch_steps_left -= 1

    # --- Отрисовка окна ---

    def paintEvent(self, event: QPaintEvent) -> None:  # noqa: N802
        del event
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        painter.setRenderHint(QPainter.RenderHint.SmoothPixmapTransform, True)

        pet_rect = self.pet_visual_rect()

        # 1. Рисуем персонажа с учётом наклона пружинного маятника вокруг макушки
        painter.save()
        if abs(self._pendulum_angle) > 0.05:
            pivot = self.pet_grab_pivot()
            painter.translate(pivot)
            painter.rotate(self._pendulum_angle)
            painter.translate(-pivot)

        if self._movie is not None:
            frame = self._movie.currentPixmap()
            if not frame.isNull():
                self._draw_scaled_pixmap(
                    painter, self._apply_background(frame), pet_rect, use_cache=False
                )
        elif self._svg_renderer is not None:
            self._draw_svg(painter, pet_rect)
        elif self._original_pixmap is not None:
            self._draw_scaled_pixmap(
                painter, self._original_pixmap, pet_rect, use_cache=True
            )
        else:
            draw_default_mascot(
                painter,
                pet_rect,
                emotion=self._emotion,
                phase=self._phase,
                is_blinking=self._is_blinking,
            )
        painter.restore()

        # 2. Если активен значок «лампочки» — рисуем его поверх головы персонажа
        if self._bulb_visible:
            self._draw_lightbulb_badge(painter, self.bulb_rect())
        elif self._grumble_text:
            self._draw_grumble_bubble(painter)

        painter.end()

    def _draw_scaled_pixmap(
        self,
        painter: QPainter,
        pixmap: QPixmap,
        target: QRectF,
        *,
        use_cache: bool = False,
    ) -> None:
        """
        Масштабирует изображение напрямую от оригинального QPixmap с учётом
        devicePixelRatio (HiDPI), KeepAspectRatio и SmoothTransformation.
        """
        dpr = max(1.0, float(self.devicePixelRatioF()))
        phys_w = max(1, int(round(target.width() * dpr)))
        phys_h = max(1, int(round(target.height() * dpr)))
        cache_key = (phys_w, phys_h, dpr)

        if (
            use_cache
            and self._scaled_pixmap_cache is not None
            and self._scaled_cache_key == cache_key
        ):
            scaled = self._scaled_pixmap_cache
        else:
            scaled = pixmap.scaled(
                phys_w,
                phys_h,
                Qt.AspectRatioMode.KeepAspectRatio,
                Qt.TransformationMode.SmoothTransformation,
            )
            scaled.setDevicePixelRatio(dpr)
            if use_cache:
                self._scaled_pixmap_cache = scaled
                self._scaled_cache_key = cache_key

        logical_w = scaled.width() / dpr
        logical_h = scaled.height() / dpr
        x = target.left() + (target.width() - logical_w) / 2.0
        y = target.top() + (target.height() - logical_h) / 2.0
        painter.drawPixmap(QPointF(x, y), scaled)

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

    def _draw_lightbulb_badge(self, painter: QPainter, rect: QRectF) -> None:
        """Рисует светящийся золотистый значок лампочки для предложения помощи с буфером."""
        painter.save()
        pulse = 1.0 + 0.06 * math.sin(self._phase * 2.5)
        cx, cy = rect.center().x(), rect.center().y()
        r = (rect.width() / 2.0) * pulse

        # Внешнее мягкое свечение
        glow = QRadialGradient(QPointF(cx, cy), r * 1.35)
        glow.setColorAt(0.0, QColor(250, 204, 21, 165))
        glow.setColorAt(1.0, QColor(250, 204, 21, 0))
        painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(QBrush(glow))
        painter.drawEllipse(QPointF(cx, cy), r * 1.25, r * 1.25)

        # Круглая тёмно-янтарная кнопка-бейдж
        painter.setPen(QPen(QColor("#FDE047"), 2.0))
        painter.setBrush(QColor("#1E293B"))
        painter.drawEllipse(QPointF(cx, cy), r * 0.88, r * 0.88)

        # Силуэт лампочки внутри бейджа
        bulb_r = r * 0.34
        painter.setPen(QPen(QColor("#FACC15"), 1.8))
        painter.setBrush(QColor("#FDE047"))
        painter.drawEllipse(QPointF(cx, cy - bulb_r * 0.25), bulb_r, bulb_r)

        # Цоколь лампочки
        base_pen = QPen(QColor("#E2E8F0"), 2.0)
        base_pen.setCapStyle(Qt.PenCapStyle.RoundCap)
        painter.setPen(base_pen)
        painter.drawLine(
            QPointF(cx - bulb_r * 0.52, cy + bulb_r * 0.95),
            QPointF(cx + bulb_r * 0.52, cy + bulb_r * 0.95),
        )
        painter.drawLine(
            QPointF(cx - bulb_r * 0.36, cy + bulb_r * 1.32),
            QPointF(cx + bulb_r * 0.36, cy + bulb_r * 1.32),
        )
        painter.restore()

    def _draw_grumble_bubble(self, painter: QPainter) -> None:
        """Рисует компактное облачко ворчания над персонажем."""
        painter.save()
        font = QFont("Segoe UI", 8)
        font.setWeight(QFont.Weight.DemiBold)
        painter.setFont(font)

        pet_rect = self.pet_visual_rect()
        bubble_y = max(4.0, pet_rect.top() - 44.0)
        bubble_rect = QRectF(4.0, bubble_y, self.width() - 8.0, 38.0)
        painter.setPen(QPen(QColor("#475569"), 1.2))
        painter.setBrush(QColor(15, 23, 42, 235))
        painter.drawRoundedRect(bubble_rect, 10.0, 10.0)

        painter.setPen(QColor("#F8FAFC"))
        painter.drawText(
            bubble_rect.adjusted(6, 2, -6, -2),
            Qt.AlignmentFlag.AlignCenter | Qt.TextFlag.TextWordWrap,
            self._grumble_text,
        )
        painter.restore()

    # --- Физика маятника (~60 FPS) и обработка событий мыши ---

    def _on_physics_tick(self) -> None:
        """
        Шаг физики затухающего пружинного маятника (~60 FPS):
        - Во время перетаскивания плавно притягивает точку захвата (макушку) к курсору;
        - Горизонтальная скорость/ускорение курсора раскачивает персонажа с инерцией;
        - После остановки или отпускания персонаж плавно возвращается в вертикаль.
        """
        now = time.monotonic()
        dt = max(0.004, min(0.05, now - self._last_physics_time))
        self._last_physics_time = now

        if self._dragging and self._drag_moved:
            # Плавное притягивание макушки (pivot) к текущему курсору
            pivot = self.pet_grab_pivot()
            target_x = self._last_cursor_global.x() - pivot.x()
            target_y = self._last_cursor_global.y() - pivot.y()
            lerp = 1.0 - math.exp(-22.0 * dt)
            new_x = self.x() + (target_x - self.x()) * lerp
            new_y = self.y() + (target_y - self.y()) * lerp
            new_pt = QPoint(int(round(new_x)), int(round(new_y)))
            if new_pt != self.pos():
                self.move(new_pt)
                self.position_changed.emit(new_pt)

            # Если курсор перестал двигаться, плавно гасим измеренную скорость
            if now - self._last_cursor_time > 0.045:
                self._cursor_vx *= math.exp(-18.0 * dt)
                self._cursor_vy *= math.exp(-18.0 * dt)

            # Вычисляем горизонтальное ускорение курсора для живой инерции маятника
            ax = (self._cursor_vx - self._prev_cursor_vx) / dt
            self._prev_cursor_vx = self._cursor_vx

            # Целевой наклон от скорости + импульс от резкого ускорения
            target_angle = max(-38.0, min(38.0, self._cursor_vx * 0.022))
            spring_k = 130.0
            damping_c = 11.5
            accel_impulse = max(-420.0, min(420.0, ax * 0.015))
            angular_acc = (
                spring_k * (target_angle - self._pendulum_angle)
                - damping_c * self._pendulum_angular_vel
                + accel_impulse
            )
        else:
            # Свободное затухающее качание после отпускания
            spring_k = 160.0
            damping_c = 10.5
            angular_acc = (
                -spring_k * self._pendulum_angle
                - damping_c * self._pendulum_angular_vel
            )

        self._pendulum_angular_vel += angular_acc * dt
        self._pendulum_angle += self._pendulum_angular_vel * dt
        self._pendulum_angle = max(-48.0, min(48.0, self._pendulum_angle))

        self.update()

        if (
            not self._dragging
            and abs(self._pendulum_angle) < 0.12
            and abs(self._pendulum_angular_vel) < 0.25
        ):
            self._pendulum_angle = 0.0
            self._pendulum_angular_vel = 0.0
            self._physics_timer.stop()
            self.update()

    def mousePressEvent(self, event: QMouseEvent) -> None:  # noqa: N802
        pos = event.position()

        if event.button() == Qt.MouseButton.LeftButton:
            # Сначала проверяем клик по значку «лампочки»
            if self._bulb_visible and self.bulb_rect().adjusted(-6, -6, 6, 6).contains(pos):
                captured_text = self._clipboard_text
                self._hide_clipboard_hint()
                if captured_text:
                    self.clipboard_action_requested.emit(captured_text)
                event.accept()
                return

            # Начинаем потенциальное перетаскивание или клик по персонажу
            self._emotion_reset_timer.stop()
            self._dragging = True
            self._drag_moved = False
            self._press_global_pos = event.globalPosition().toPoint()
            self._press_window_pos = self.pos()
            self._last_cursor_global = event.globalPosition()
            self._last_cursor_time = time.monotonic()
            self._cursor_vx = 0.0
            self._cursor_vy = 0.0
            self._prev_cursor_vx = 0.0
            self._last_release_speed = 0.0
            self._emotion_before_drag = self._emotion
            self.setCursor(QCursor(Qt.CursorShape.ClosedHandCursor))
            event.accept()
            return

        if event.button() == Qt.MouseButton.RightButton:
            self._show_context_menu(event.globalPosition().toPoint())
            event.accept()
            return

        super().mousePressEvent(event)

    def mouseMoveEvent(self, event: QMouseEvent) -> None:  # noqa: N802
        if self._dragging:
            now = time.monotonic()
            current_global = event.globalPosition()
            delta_from_press = current_global.toPoint() - self._press_global_pos

            if (
                not self._drag_moved
                and delta_from_press.manhattanLength() >= QApplication.startDragDistance()
            ):
                self._drag_moved = True
                self._emotion_reset_timer.stop()
                self.set_emotion(EMOTION_DRAG, auto_reset_ms=0)
                self._last_physics_time = now
                if not self._physics_timer.isActive():
                    self._physics_timer.start()

            if self._drag_moved:
                dt = max(0.004, now - self._last_cursor_time)
                dx = current_global.x() - self._last_cursor_global.x()
                dy = current_global.y() - self._last_cursor_global.y()
                inst_vx = dx / dt
                inst_vy = dy / dt
                # Лёгкое сглаживание скорости курсора, чтобы отфильтровать дребезг мыши
                self._cursor_vx = self._cursor_vx * 0.55 + inst_vx * 0.45
                self._cursor_vy = self._cursor_vy * 0.55 + inst_vy * 0.45
                self._last_release_speed = math.hypot(self._cursor_vx, self._cursor_vy)
                self._last_cursor_global = current_global
                self._last_cursor_time = now
            event.accept()
            return

        # Меняем курсор при наведении на лампочку или персонажа
        pos = event.position()
        if self._bulb_visible and self.bulb_rect().adjusted(-6, -6, 6, 6).contains(pos):
            self.setCursor(QCursor(Qt.CursorShape.PointingHandCursor))
            self.setToolTip(
                "Нажмите, чтобы предложить объяснить или перевести текст из буфера обмена"
            )
        elif self.pet_visual_rect().contains(pos):
            self.setCursor(QCursor(Qt.CursorShape.OpenHandCursor))
            self.setToolTip(
                "ЛКМ — пузырь раздумий | Перетаскивание — маятник за макушку | ПКМ — меню"
            )
        else:
            self.unsetCursor()
            self.setToolTip("")

        super().mouseMoveEvent(event)

    def mouseReleaseEvent(self, event: QMouseEvent) -> None:  # noqa: N802
        if event.button() == Qt.MouseButton.LeftButton and self._dragging:
            self._dragging = False
            self.setCursor(QCursor(Qt.CursorShape.OpenHandCursor))

            if self._drag_moved:
                # Проверяем, был ли это резкий бросок (скорость выше порога)
                recent_move = (time.monotonic() - self._last_cursor_time) < 0.12
                throw_speed = self._last_release_speed if recent_move else 0.0

                self.config.character["pos_x"] = self.x()
                self.config.character["pos_y"] = self.y()
                self.config.save()

                if throw_speed >= self.THROW_SPEED_THRESHOLD:
                    # Импульс раскачивания + эмоция ANGRY на 2 секунды, затем IDLE
                    direction = 1.0 if self._cursor_vx >= 0 else -1.0
                    self._pendulum_angular_vel += direction * min(280.0, throw_speed * 0.14)
                    self.set_emotion(EMOTION_ANGRY, auto_reset_ms=self.EMOTION_RESET_MS)
                    self.show_grumble("Эй! Не кидайся мной!", duration_ms=2000)
                else:
                    restored = (
                        EMOTION_THINKING
                        if self._emotion_before_drag == EMOTION_THINKING
                        else EMOTION_IDLE
                    )
                    self.set_emotion(restored, auto_reset_ms=0)
                    if bool(self.config.persona.get("grumpy_mode", False)):
                        self.show_grumble("Эй, аккуратнее таскай меня!")

                if not self._physics_timer.isActive():
                    self._last_physics_time = time.monotonic()
                    self._physics_timer.start()
            else:
                # Обычный клик по персонажу — открываем/скрываем пузырь раздумий
                self.clicked.emit()

            event.accept()
            return

        super().mouseReleaseEvent(event)

    def _show_context_menu(self, global_pos: QPoint) -> None:
        menu = QMenu(self)
        menu.setStyleSheet(
            """
            QMenu {
                background-color: #161B26;
                color: #F1F5F9;
                border: 1px solid #2A3447;
                border-radius: 8px;
                padding: 6px;
            }
            QMenu::item {
                padding: 7px 16px;
                border-radius: 6px;
            }
            QMenu::item:selected {
                background-color: #2563EB;
                color: #FFFFFF;
            }
            QMenu::separator {
                height: 1px;
                background: #2A3447;
                margin: 4px 8px;
            }
            """
        )

        act_chat = QAction("Открыть / скрыть чат", self)
        act_chat.triggered.connect(self.clicked.emit)
        menu.addAction(act_chat)

        act_hub = QAction("Открыть настройки (Хаб)", self)
        act_hub.triggered.connect(self.open_hub_requested.emit)
        menu.addAction(act_hub)

        act_reset = QAction("Вернуть в угол экрана", self)
        act_reset.triggered.connect(self.reset_position)
        menu.addAction(act_reset)

        menu.addSeparator()

        act_hide = QAction("Скрыть персонажа", self)
        act_hide.triggered.connect(self.hide)
        menu.addAction(act_hide)

        act_quit = QAction("Выход", self)
        act_quit.triggered.connect(self.quit_requested.emit)
        menu.addAction(act_quit)

        menu.exec(global_pos)
