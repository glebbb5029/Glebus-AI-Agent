"""
Модуль компактного окна диалога с ИИ-моделью.

Отвечает за:
- Плавное появление и скрытие рядом с персонажем с учётом границ монитора;
- Современную тёмную тему в стиле мессенджеров;
- Поддержку Markdown и подсветки синтаксиса кода (markdown + Pygments);
- Асинхронную отправку сообщений через QThread (AIChatWorker) без зависания UI;
- Явное подтверждение пользователем действий с текстом из буфера обмена
  (объяснить / перевести) — ничего не уходит в API без клика по кнопке;
- Учёт потраченных токенов и стоимости текущей сессии;
- Анимацию оттаскивания окна в сторону в «Режиме вредины».
"""

from __future__ import annotations

import html
import random
import re
from datetime import datetime
from typing import Any

from PyQt6.QtCore import (
    QEasingCurve,
    QEvent,
    QPoint,
    QPropertyAnimation,
    QRect,
    Qt,
    QTimer,
    pyqtSignal,
)
from PyQt6.QtGui import QGuiApplication, QKeyEvent, QMouseEvent
from PyQt6.QtWidgets import (
    QApplication,
    QComboBox,
    QFrame,
    QHBoxLayout,
    QLabel,
    QPlainTextEdit,
    QPushButton,
    QScrollArea,
    QSizePolicy,
    QVBoxLayout,
    QWidget,
)

from api_client import AIChatWorker, ChatResponse
from config import ConfigManager, EMOTION_ANGRY, EMOTION_IDLE, EMOTION_THINKING

# Регулярное выражение для выделения блоков кода ```lang ... ```
_FENCED_CODE_RE = re.compile(r"```([a-zA-Z0-9_+-]*)\n(.*?)```", re.DOTALL)


def render_markdown_to_html(text: str) -> str:
    """
    Преобразует Markdown-ответ нейросети в безопасный HTML с подсветкой кода.

    Использует Pygments (с inline-стилями noclasses=True для 100% совместимости
    с движком RichText в PyQt6) и библиотеку markdown. Если пакеты не установлены,
    применяется аккуратный базовый рендер без падения приложения.
    """
    code_placeholders: dict[str, str] = {}

    def _highlight_block(match: re.Match[str]) -> str:
        lang = (match.group(1) or "").strip()
        code = match.group(2).rstrip("\n")
        placeholder = f"@@CODEBLOCK{len(code_placeholders)}@@"

        rendered_code = _format_code_with_pygments(code, lang)
        lang_badge = html.escape(lang.upper()) if lang else "CODE"
        block_html = (
            '<div style="background-color:#0B0F19; border:1px solid #263044; '
            'padding:8px 10px; margin:6px 0;">'
            f'<div style="color:#64748B; font-size:10px; font-weight:600; '
            f'margin-bottom:4px;">{lang_badge}</div>'
            f"{rendered_code}"
            "</div>"
        )
        code_placeholders[placeholder] = block_html
        return placeholder

    # Выносим блоки кода до прогона через markdown, чтобы гарантировать inline-стили Pygments
    preprocessed = _FENCED_CODE_RE.sub(_highlight_block, text)

    try:
        import markdown as md_lib

        html_body = md_lib.markdown(
            preprocessed,
            extensions=["tables", "nl2br", "sane_lists"],
        )
    except ImportError:
        escaped = html.escape(preprocessed).replace("\n", "<br>")
        html_body = f"<p>{escaped}</p>"

    # Подставляем обратно подсвеченные блоки кода
    for placeholder, block_html in code_placeholders.items():
        html_body = html_body.replace(f"<p>{placeholder}</p>", block_html)
        html_body = html_body.replace(placeholder, block_html)

    # Инлайн-оформление тегов <code> (вне <pre>) и ссылок
    html_body = html_body.replace(
        "<code>",
        '<code style="background-color:#0F172A; color:#38BDF8; '
        'font-family:Consolas, monospace; padding:1px 4px;">',
    )
    html_body = html_body.replace(
        "<a ",
        '<a style="color:#38BDF8; text-decoration:underline;" ',
    )
    return html_body


def _format_code_with_pygments(code: str, lang: str) -> str:
    """Подсвечивает блок кода через Pygments с inline-стилями для PyQt6 RichText."""
    try:
        from pygments import highlight
        from pygments.formatters import HtmlFormatter
        from pygments.lexers import TextLexer, get_lexer_by_name, guess_lexer
        from pygments.util import ClassNotFound

        try:
            lexer = get_lexer_by_name(lang) if lang else guess_lexer(code)
        except ClassNotFound:
            lexer = TextLexer()

        formatter = HtmlFormatter(
            style="monokai",
            noclasses=True,
            nowrap=True,
        )
        highlighted = highlight(code, lexer, formatter)
        return (
            '<pre style="margin:0; font-family:Consolas, monospace; '
            'font-size:12px; color:#E2E8F0; white-space:pre-wrap;">'
            f"{highlighted}</pre>"
        )
    except Exception:  # noqa: BLE001
        return (
            '<pre style="margin:0; font-family:Consolas, monospace; '
            'font-size:12px; color:#E2E8F0; white-space:pre-wrap;">'
            f"{html.escape(code)}</pre>"
        )


class MessageBubble(QFrame):
    """Отдельный «пузырёк» сообщения в ленте чата."""

    def __init__(
        self,
        role: str,
        raw_text: str,
        is_error: bool = False,
        parent: QWidget | None = None,
    ) -> None:
        super().__init__(parent)
        self.raw_text = raw_text

        is_user = role == "user"
        outer = QHBoxLayout(self)
        outer.setContentsMargins(0, 2, 0, 2)
        outer.setSpacing(6)

        if is_user:
            outer.addStretch(1)

        card = QFrame(self)
        card.setSizePolicy(QSizePolicy.Policy.Maximum, QSizePolicy.Policy.Preferred)
        card.setMaximumWidth(335)

        if is_error:
            card.setStyleSheet(
                """
                QFrame {
                    background-color: #3B1822;
                    border: 1px solid #9F1239;
                    border-radius: 12px;
                }
                """
            )
        elif is_user:
            card.setStyleSheet(
                """
                QFrame {
                    background-color: #1D4ED8;
                    border: 1px solid #2563EB;
                    border-radius: 12px;
                }
                """
            )
        else:
            card.setStyleSheet(
                """
                QFrame {
                    background-color: #1A2234;
                    border: 1px solid #2B364E;
                    border-radius: 12px;
                }
                """
            )

        card_layout = QVBoxLayout(card)
        card_layout.setContentsMargins(11, 8, 11, 7)
        card_layout.setSpacing(4)

        body = QLabel(card)
        body.setWordWrap(True)
        body.setOpenExternalLinks(True)
        body.setTextInteractionFlags(
            Qt.TextInteractionFlag.TextSelectableByMouse
            | Qt.TextInteractionFlag.LinksAccessibleByMouse
        )
        body.setStyleSheet(
            "background: transparent; border: none; color: #F1F5F9; "
            "font-size: 13px; line-height: 1.45;"
        )

        if is_user or is_error:
            body.setTextFormat(Qt.TextFormat.PlainText)
            body.setText(raw_text)
        else:
            body.setTextFormat(Qt.TextFormat.RichText)
            body.setText(render_markdown_to_html(raw_text))

        card_layout.addWidget(body)

        # Нижняя строка: время отправки и кнопка копирования для ответов ассистента
        meta_row = QHBoxLayout()
        meta_row.setContentsMargins(0, 0, 0, 0)
        meta_row.setSpacing(6)

        time_lbl = QLabel(datetime.now().strftime("%H:%M"), card)
        time_lbl.setStyleSheet(
            "background: transparent; border: none; color: #94A3B8; font-size: 10px;"
        )
        meta_row.addWidget(time_lbl)
        meta_row.addStretch(1)

        if not is_user and not is_error:
            copy_btn = QPushButton("Копировать", card)
            copy_btn.setCursor(Qt.CursorShape.PointingHandCursor)
            copy_btn.setStyleSheet(
                """
                QPushButton {
                    background: transparent;
                    border: none;
                    color: #94A3B8;
                    font-size: 10px;
                    padding: 1px 4px;
                }
                QPushButton:hover {
                    color: #38BDF8;
                }
                """
            )
            copy_btn.clicked.connect(lambda: self._copy_text(copy_btn))
            meta_row.addWidget(copy_btn)

        card_layout.addLayout(meta_row)
        outer.addWidget(card)

        if not is_user:
            outer.addStretch(1)

    def _copy_text(self, btn: QPushButton) -> None:
        clipboard = QApplication.clipboard()
        if clipboard is not None:
            clipboard.setText(self.raw_text)
        btn.setText("Скопировано")
        QTimer.singleShot(1400, lambda: btn.setText("Копировать"))


class ChatWindow(QWidget):
    """
    Компактное плавающее окно чата рядом с персонажем.

    Сигналы:
    - emotion_changed(str): запрос смены эмоции персонажа на оверлее;
    - usage_updated(int, int, float): обновление счётчика токенов и стоимости сессии;
    - open_hub_requested(): открыть окно настроек (Хаб);
    - model_changed(str): пользователь переключил модель прямо из шапки чата.
    """

    emotion_changed = pyqtSignal(str)
    usage_updated = pyqtSignal(int, int, float)
    open_hub_requested = pyqtSignal()
    model_changed = pyqtSignal(str)

    def __init__(self, config: ConfigManager, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.config = config

        self.setWindowFlags(
            Qt.WindowType.FramelessWindowHint
            | Qt.WindowType.WindowStaysOnTopHint
            | Qt.WindowType.Tool
        )
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)
        self.resize(410, 540)

        # История сообщений диалога для передачи в API (role/content)
        self._history: list[dict[str, str]] = []
        self._active_worker: AIChatWorker | None = None
        self._pending_clipboard_text: str = ""

        # Статистика токенов за текущую сессию
        self.session_input_tokens: int = 0
        self.session_output_tokens: int = 0

        # Поддержка перетаскивания самого окна чата за заголовок
        self._header_dragging: bool = False
        self._header_drag_offset: QPoint = QPoint()

        # Анимации плавного появления и оттаскивания окна в режиме вредины
        self._fade_anim = QPropertyAnimation(self, b"windowOpacity", self)
        self._fade_anim.setDuration(190)
        self._fade_anim.setEasingCurve(QEasingCurve.Type.OutCubic)

        self._nudge_anim = QPropertyAnimation(self, b"pos", self)
        self._nudge_anim.setDuration(280)
        self._nudge_anim.setEasingCurve(QEasingCurve.Type.OutBack)

        self._build_ui()
        self.sync_from_config()

        # Приветственное сообщение в ленте
        self._append_bubble(
            "assistant",
            "Привет! Я твой настольный ИИ-помощник **Glebus**. Напиши вопрос ниже — помогу с кодом, текстом или идеями.",
        )

    def _build_ui(self) -> None:
        root_layout = QVBoxLayout(self)
        root_layout.setContentsMargins(6, 6, 6, 6)

        container = QFrame(self)
        container.setObjectName("chatContainer")
        container.setStyleSheet(
            """
            #chatContainer {
                background-color: #0F141F;
                border: 1px solid #263248;
                border-radius: 16px;
            }
            QScrollArea {
                background: transparent;
                border: none;
            }
            QScrollBar:vertical {
                background: transparent;
                width: 7px;
                margin: 2px;
            }
            QScrollBar::handle:vertical {
                background: #334155;
                border-radius: 3px;
                min-height: 24px;
            }
            QScrollBar::add-line:vertical, QScrollBar::sub-line:vertical {
                height: 0px;
            }
            """
        )
        root_layout.addWidget(container)

        main_layout = QVBoxLayout(container)
        main_layout.setContentsMargins(12, 10, 12, 10)
        main_layout.setSpacing(8)

        # --- Шапка окна (можно перетаскивать мышкой) ---
        self._header = QFrame(container)
        self._header.setStyleSheet("background: transparent; border: none;")
        header_layout = QHBoxLayout(self._header)
        header_layout.setContentsMargins(2, 0, 2, 2)
        header_layout.setSpacing(6)

        title_lbl = QLabel("Glebus AI", self._header)
        title_lbl.setStyleSheet(
            "color: #F8FAFC; font-size: 14px; font-weight: 700; background: transparent;"
        )
        header_layout.addWidget(title_lbl)

        self._model_combo = QComboBox(self._header)
        self._model_combo.setMinimumWidth(145)
        self._model_combo.setMaximumWidth(185)
        self._model_combo.setStyleSheet(
            """
            QComboBox {
                background-color: #1A2234;
                color: #CBD5E1;
                border: 1px solid #2B364E;
                border-radius: 8px;
                padding: 3px 8px;
                font-size: 11px;
            }
            QComboBox QAbstractItemView {
                background-color: #161D2C;
                color: #F1F5F9;
                selection-background-color: #2563EB;
                border: 1px solid #2B364E;
            }
            """
        )
        self._model_combo.currentTextChanged.connect(self._on_model_combo_changed)
        header_layout.addWidget(self._model_combo)

        header_layout.addStretch(1)

        btn_style = """
            QPushButton {
                background-color: #1A2234;
                color: #CBD5E1;
                border: 1px solid #2B364E;
                border-radius: 7px;
                padding: 4px 8px;
                font-size: 11px;
            }
            QPushButton:hover {
                background-color: #253048;
                color: #FFFFFF;
            }
        """

        clear_btn = QPushButton("Очистить", self._header)
        clear_btn.setToolTip("Очистить историю текущего диалога")
        clear_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        clear_btn.setStyleSheet(btn_style)
        clear_btn.clicked.connect(self.clear_chat)
        header_layout.addWidget(clear_btn)

        hub_btn = QPushButton("Хаб", self._header)
        hub_btn.setToolTip("Открыть окно настроек")
        hub_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        hub_btn.setStyleSheet(btn_style)
        hub_btn.clicked.connect(self.open_hub_requested.emit)
        header_layout.addWidget(hub_btn)

        close_btn = QPushButton("×", self._header)
        close_btn.setFixedSize(26, 26)
        close_btn.setToolTip("Свернуть окно чата")
        close_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        close_btn.setStyleSheet(
            """
            QPushButton {
                background-color: #1A2234;
                color: #94A3B8;
                border: 1px solid #2B364E;
                border-radius: 7px;
                font-size: 15px;
                font-weight: 700;
            }
            QPushButton:hover {
                background-color: #7F1D1D;
                color: #FFFFFF;
                border-color: #991B1B;
            }
            """
        )
        close_btn.clicked.connect(self.hide_animated)
        header_layout.addWidget(close_btn)

        main_layout.addWidget(self._header)

        # --- Баннер подтверждения действия с буфером обмена (скрыт по умолчанию) ---
        # Гарантирует, что содержимое буфера НИКОГДА не отправляется в ИИ без явного клика!
        self._clip_banner = QFrame(container)
        self._clip_banner.setVisible(False)
        self._clip_banner.setStyleSheet(
            """
            QFrame {
                background-color: #17253B;
                border: 1px solid #38BDF8;
                border-radius: 10px;
            }
            """
        )
        clip_layout = QVBoxLayout(self._clip_banner)
        clip_layout.setContentsMargins(10, 8, 10, 8)
        clip_layout.setSpacing(6)

        clip_title = QLabel(
            "Найден текст в буфере обмена. Отправить его в ИИ?",
            self._clip_banner,
        )
        clip_title.setStyleSheet(
            "color: #7DD3FC; font-size: 11px; font-weight: 700; border: none; background: transparent;"
        )
        clip_layout.addWidget(clip_title)

        self._clip_preview = QLabel("", self._clip_banner)
        self._clip_preview.setWordWrap(True)
        self._clip_preview.setStyleSheet(
            "color: #E2E8F0; font-size: 11px; border: none; background: transparent;"
        )
        clip_layout.addWidget(self._clip_preview)

        clip_btns = QHBoxLayout()
        clip_btns.setSpacing(6)

        explain_btn = QPushButton("Объяснить", self._clip_banner)
        explain_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        explain_btn.setStyleSheet(
            """
            QPushButton {
                background-color: #2563EB;
                color: #FFFFFF;
                border: none;
                border-radius: 6px;
                padding: 5px 10px;
                font-size: 11px;
                font-weight: 600;
            }
            QPushButton:hover { background-color: #1D4ED8; }
            """
        )
        explain_btn.clicked.connect(lambda: self._confirm_clipboard_action("explain"))
        clip_btns.addWidget(explain_btn)

        translate_btn = QPushButton("Перевести", self._clip_banner)
        translate_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        translate_btn.setStyleSheet(
            """
            QPushButton {
                background-color: #0D9488;
                color: #FFFFFF;
                border: none;
                border-radius: 6px;
                padding: 5px 10px;
                font-size: 11px;
                font-weight: 600;
            }
            QPushButton:hover { background-color: #0F766E; }
            """
        )
        translate_btn.clicked.connect(
            lambda: self._confirm_clipboard_action("translate")
        )
        clip_btns.addWidget(translate_btn)

        dismiss_btn = QPushButton("Отмена", self._clip_banner)
        dismiss_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        dismiss_btn.setStyleSheet(btn_style)
        dismiss_btn.clicked.connect(self._dismiss_clipboard_banner)
        clip_btns.addWidget(dismiss_btn)
        clip_btns.addStretch(1)

        clip_layout.addLayout(clip_btns)
        main_layout.addWidget(self._clip_banner)

        # --- Прокручиваемая лента сообщений ---
        self._scroll_area = QScrollArea(container)
        self._scroll_area.setWidgetResizable(True)
        self._scroll_area.setHorizontalScrollBarPolicy(
            Qt.ScrollBarPolicy.ScrollBarAlwaysOff
        )

        self._messages_host = QWidget()
        self._messages_host.setStyleSheet("background: transparent;")
        self._messages_layout = QVBoxLayout(self._messages_host)
        self._messages_layout.setContentsMargins(2, 4, 4, 4)
        self._messages_layout.setSpacing(6)
        self._messages_layout.addStretch(1)

        self._scroll_area.setWidget(self._messages_host)
        main_layout.addWidget(self._scroll_area, stretch=1)

        # Индикатор статуса («Думает...»)
        self._status_lbl = QLabel("", container)
        self._status_lbl.setVisible(False)
        self._status_lbl.setStyleSheet(
            "color: #38BDF8; font-size: 11px; font-style: italic; background: transparent;"
        )
        main_layout.addWidget(self._status_lbl)

        # --- Панель ввода сообщения ---
        input_row = QHBoxLayout()
        input_row.setSpacing(6)

        self._input = QPlainTextEdit(container)
        self._input.setPlaceholderText("Напишите сообщение… (Enter — отправить, Shift+Enter — перенос)")
        self._input.setFixedHeight(64)
        self._input.installEventFilter(self)
        self._input.setStyleSheet(
            """
            QPlainTextEdit {
                background-color: #161E2E;
                color: #F8FAFC;
                border: 1px solid #2B364E;
                border-radius: 10px;
                padding: 8px;
                font-size: 13px;
            }
            QPlainTextEdit:focus {
                border-color: #38BDF8;
            }
            """
        )
        input_row.addWidget(self._input, stretch=1)

        self._send_btn = QPushButton("Отправить", container)
        self._send_btn.setFixedHeight(64)
        self._send_btn.setMinimumWidth(86)
        self._send_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        self._send_btn.setStyleSheet(
            """
            QPushButton {
                background-color: #2563EB;
                color: #FFFFFF;
                border: none;
                border-radius: 10px;
                font-size: 12px;
                font-weight: 700;
                padding: 0 12px;
            }
            QPushButton:hover {
                background-color: #1D4ED8;
            }
            QPushButton:disabled {
                background-color: #334155;
                color: #94A3B8;
            }
            """
        )
        self._send_btn.clicked.connect(self._on_send_clicked)
        input_row.addWidget(self._send_btn)

        main_layout.addLayout(input_row)

        # --- Нижняя строка статистики сессии (токены и стоимость) ---
        self._stats_lbl = QLabel("", container)
        self._stats_lbl.setStyleSheet(
            "color: #64748B; font-size: 10px; background: transparent;"
        )
        main_layout.addWidget(self._stats_lbl)
        self._refresh_stats_label()

    # --- Синхронизация настроек ---

    def sync_from_config(self) -> None:
        """Обновляет список моделей и расчёт стоимости при изменении конфига в Хабе."""
        self._model_combo.blockSignals(True)
        self._model_combo.clear()
        models = list(self.config.api.get("saved_models", []))
        current = str(self.config.api.get("model", ""))
        if current and current not in models:
            models.insert(0, current)
        self._model_combo.addItems(models)
        if current:
            self._model_combo.setCurrentText(current)
        self._model_combo.blockSignals(False)
        self._refresh_stats_label()

    def _on_model_combo_changed(self, model_id: str) -> None:
        cleaned = model_id.strip()
        if not cleaned or cleaned == self.config.api.get("model"):
            return
        self.config.api["model"] = cleaned
        self.config.save()
        self.model_changed.emit(cleaned)

    # --- Позиционирование и плавное появление рядом с персонажем ---

    def position_near_pet(self, pet_geometry: QRect) -> None:
        """Размещает окно чата рядом с персонажем, не выходя за пределы экрана."""
        screen = QGuiApplication.screenAt(pet_geometry.center()) or QGuiApplication.primaryScreen()
        if not screen:
            return
        avail = screen.availableGeometry()
        margin = 12

        # Предпочитаем ставить чат слева от персонажа, если хватает места; иначе справа
        if pet_geometry.left() - self.width() - margin >= avail.left():
            x = pet_geometry.left() - self.width() - margin
        else:
            x = pet_geometry.right() + margin

        # По вертикали выравниваем по нижней кромке персонажа
        y = pet_geometry.bottom() - self.height()

        # Жёстко удерживаем окно внутри видимой области экрана
        x = max(avail.left() + 8, min(x, avail.right() - self.width() - 8))
        y = max(avail.top() + 8, min(y, avail.bottom() - self.height() - 8))
        self.move(x, y)

    def show_near_pet(self, pet_geometry: QRect) -> None:
        """Плавно показывает окно чата рядом с персонажем."""
        self.position_near_pet(pet_geometry)
        self._fade_anim.stop()
        try:
            self._fade_anim.finished.disconnect()
        except TypeError:
            pass
        self.setWindowOpacity(0.0)
        self.show()
        self.raise_()
        self.activateWindow()
        self._fade_anim.setStartValue(0.0)
        self._fade_anim.setEndValue(1.0)
        self._fade_anim.start()
        self._input.setFocus()

    def hide_animated(self) -> None:
        """Плавно скрывает окно чата."""
        if not self.isVisible():
            return
        self._fade_anim.stop()
        try:
            self._fade_anim.finished.disconnect()
        except TypeError:
            pass
        self._fade_anim.setStartValue(self.windowOpacity())
        self._fade_anim.setEndValue(0.0)
        self._fade_anim.finished.connect(self.hide)
        self._fade_anim.start()

    def toggle_near_pet(self, pet_geometry: QRect) -> None:
        if self.isVisible():
            self.hide_animated()
        else:
            self.show_near_pet(pet_geometry)

    def nudge_aside(self) -> None:
        """
        «Режим вредины»: персонаж слегка оттаскивает открытое окно чата в сторону.
        """
        if not self.isVisible():
            return
        screen = QGuiApplication.screenAt(self.geometry().center()) or QGuiApplication.primaryScreen()
        if not screen:
            return
        avail = screen.availableGeometry()
        dx = random.choice([-65, -45, 45, 65])
        dy = random.randint(-25, 25)
        target_x = max(avail.left() + 10, min(self.x() + dx, avail.right() - self.width() - 10))
        target_y = max(avail.top() + 10, min(self.y() + dy, avail.bottom() - self.height() - 10))

        self._nudge_anim.stop()
        self._nudge_anim.setStartValue(self.pos())
        self._nudge_anim.setEndValue(QPoint(target_x, target_y))
        self._nudge_anim.start()

    # --- Подтверждение действий с буфером обмена ---

    def offer_clipboard_text(self, text: str, pet_geometry: QRect) -> None:
        """
        Открывает чат и показывает баннер с текстом из буфера обмена.
        Запрос к API НЕ выполняется, пока пользователь явно не нажмёт
        «Объяснить» или «Перевести».
        """
        self._pending_clipboard_text = text.strip()
        preview = self._pending_clipboard_text.replace("\n", " ")
        if len(preview) > 160:
            preview = preview[:157] + "..."
        self._clip_preview.setText(f"«{preview}»")
        self._clip_banner.setVisible(True)

        if not self.isVisible():
            self.show_near_pet(pet_geometry)
        else:
            self.raise_()
            self.activateWindow()

    def _dismiss_clipboard_banner(self) -> None:
        self._pending_clipboard_text = ""
        self._clip_banner.setVisible(False)

    def _confirm_clipboard_action(self, mode: str) -> None:
        """Выполняется только после явного клика пользователя по кнопке подтверждения."""
        text = self._pending_clipboard_text
        self._dismiss_clipboard_banner()
        if not text:
            return

        if mode == "translate":
            prompt = (
                "Переведи следующий текст на русский язык (или на английский, "
                "если текст уже на русском) максимально естественно и точно:\n\n"
                f"{text}"
            )
        else:
            prompt = (
                "Объясни простым и понятным языком смысл следующего фрагмента:\n\n"
                f"{text}"
            )
        self.send_message(prompt)

    # --- Отправка и получение сообщений ---

    def clear_chat(self) -> None:
        """Очищает историю диалога и виджеты сообщений."""
        self._history.clear()
        while self._messages_layout.count() > 1:
            item = self._messages_layout.takeAt(0)
            widget = item.widget() if item is not None else None
            if widget is not None:
                widget.deleteLater()
        self._append_bubble("assistant", "История диалога очищена. О чём поговорим?")

    def _append_bubble(self, role: str, text: str, is_error: bool = False) -> None:
        bubble = MessageBubble(role=role, raw_text=text, is_error=is_error)
        # Вставляем перед замыкающим stretch-элементом
        self._messages_layout.insertWidget(self._messages_layout.count() - 1, bubble)
        QTimer.singleShot(25, self._scroll_to_bottom)

    def _scroll_to_bottom(self) -> None:
        bar = self._scroll_area.verticalScrollBar()
        if bar is not None:
            bar.setValue(bar.maximum())

    def _on_send_clicked(self) -> None:
        text = self._input.toPlainText().strip()
        if not text:
            return
        self._input.clear()
        self.send_message(text)

    def send_message(self, user_text: str) -> None:
        """Запускает асинхронный запрос к API через QThread."""
        if self._active_worker is not None and self._active_worker.isRunning():
            return

        cleaned = user_text.strip()
        if not cleaned:
            return

        self._append_bubble("user", cleaned)
        self._history.append({"role": "user", "content": cleaned})

        self._set_busy(True)
        # Переводим персонажа в состояние размышления
        self.emotion_changed.emit(EMOTION_THINKING)

        worker = AIChatWorker(
            base_url=str(self.config.api.get("base_url", "")),
            api_key=str(self.config.api.get("api_key", "")),
            model=str(self.config.api.get("model", "")),
            system_prompt=str(self.config.persona.get("system_prompt", "")),
            grumpy_mode=bool(self.config.persona.get("grumpy_mode", False)),
            messages=self._history,
            context_limit=int(self.config.api.get("context_limit", 16) or 16),
            parent=self,
        )
        worker.response_ready.connect(self._on_worker_success)
        worker.error_occurred.connect(self._on_worker_error)
        worker.finished.connect(self._on_worker_finished)
        self._active_worker = worker
        worker.start()

    def _on_worker_success(self, response: ChatResponse) -> None:
        self._history.append({"role": "assistant", "content": response.text})
        self._append_bubble("assistant", response.text)

        # Обновляем статистику токенов и стоимости текущей сессии
        self.session_input_tokens += response.input_tokens
        self.session_output_tokens += response.output_tokens
        self._refresh_stats_label()

        total_cost = self.config.calculate_cost(
            self.session_input_tokens, self.session_output_tokens
        )
        self.usage_updated.emit(
            self.session_input_tokens, self.session_output_tokens, total_cost
        )

        # Переключаем эмоцию персонажа согласно тегу, который вернула нейросеть
        self.emotion_changed.emit(response.emotion or EMOTION_IDLE)

    def _on_worker_error(self, error_text: str) -> None:
        # Убираем последнее пользовательское сообщение из контекста при ошибке,
        # чтобы диалог не рассинхронизировался
        if self._history and self._history[-1].get("role") == "user":
            self._history.pop()
        self._append_bubble("assistant", error_text, is_error=True)
        self.emotion_changed.emit(EMOTION_ANGRY)

    def _on_worker_finished(self) -> None:
        self._set_busy(False)
        if self._active_worker is not None:
            self._active_worker.deleteLater()
            self._active_worker = None

    def _set_busy(self, busy: bool) -> None:
        self._send_btn.setEnabled(not busy)
        self._input.setReadOnly(busy)
        self._status_lbl.setVisible(busy)
        self._status_lbl.setText("Персонаж думает над ответом…" if busy else "")

    def _refresh_stats_label(self) -> None:
        cost = self.config.calculate_cost(
            self.session_input_tokens, self.session_output_tokens
        )
        self._stats_lbl.setText(
            f"Сессия: {self.session_input_tokens} in / {self.session_output_tokens} out токенов"
            f"  •  Стоимость: ${cost:.5f}"
        )

    def stop_background_tasks(self) -> None:
        """Корректно завершает фоновый поток при выходе из приложения."""
        if self._active_worker is not None and self._active_worker.isRunning():
            self._active_worker.requestInterruption()
            self._active_worker.quit()
            self._active_worker.wait(1500)

    # --- Отправка по Enter и перетаскивание окна за шапку ---

    def eventFilter(self, watched: Any, event: QEvent) -> bool:  # noqa: N802
        if watched is self._input and event.type() == QEvent.Type.KeyPress:
            key_event = event
            if isinstance(key_event, QKeyEvent):
                if key_event.key() in (Qt.Key.Key_Return, Qt.Key.Key_Enter):
                    if not (key_event.modifiers() & Qt.KeyboardModifier.ShiftModifier):
                        self._on_send_clicked()
                        return True
        return super().eventFilter(watched, event)

    def mousePressEvent(self, event: QMouseEvent) -> None:  # noqa: N802
        if (
            event.button() == Qt.MouseButton.LeftButton
            and self._header.geometry().contains(event.position().toPoint())
        ):
            self._header_dragging = True
            self._header_drag_offset = (
                event.globalPosition().toPoint() - self.frameGeometry().topLeft()
            )
            event.accept()
            return
        super().mousePressEvent(event)

    def mouseMoveEvent(self, event: QMouseEvent) -> None:  # noqa: N802
        if self._header_dragging:
            self.move(event.globalPosition().toPoint() - self._header_drag_offset)
            event.accept()
            return
        super().mouseMoveEvent(event)

    def mouseReleaseEvent(self, event: QMouseEvent) -> None:  # noqa: N802
        if event.button() == Qt.MouseButton.LeftButton and self._header_dragging:
            self._header_dragging = False
            event.accept()
            return
        super().mouseReleaseEvent(event)
