"""
Модуль «Пузыря раздумий» (Thought Bubble) для общения с ИИ-моделью.

Заменяет старое окно мессенджера компактным облачком мыслей рядом с персонажем:
- Открывается по клику на персонажа;
- Содержит поле для ввода вопроса и область сгенерированного ответа (с Markdown и кодом);
- После получения ответа автоматически скрывается спустя 0,05 сек × количество символов;
- При новом вводе текста или новом вопросе таймер скрытия сбрасывается;
- Отправляет выбранную эмоцию персонажу (персонаж автоматически вернётся в IDLE через 2 сек).
"""

from __future__ import annotations

import html
import random
import re
from typing import Any

from PyQt6.QtCore import (
    QEasingCurve,
    QPoint,
    QPointF,
    QPropertyAnimation,
    QRect,
    QRectF,
    Qt,
    QTimer,
    pyqtSignal,
)
from PyQt6.QtGui import (
    QColor,
    QGuiApplication,
    QKeyEvent,
    QPainter,
    QPaintEvent,
    QPen,
)
from PyQt6.QtWidgets import (
    QFrame,
    QHBoxLayout,
    QLabel,
    QPlainTextEdit,
    QPushButton,
    QScrollArea,
    QVBoxLayout,
    QWidget,
)

from api_client import AIChatWorker, ChatResponse
from config import ConfigManager, EMOTION_ANGRY, EMOTION_IDLE, EMOTION_THINKING

_FENCED_CODE_RE = re.compile(r"```([a-zA-Z0-9_+-]*)\n(.*?)```", re.DOTALL)


def render_markdown_to_html(text: str) -> str:
    """Преобразует Markdown-ответ нейросети в безопасный HTML для PyQt6 RichText."""
    code_placeholders: dict[str, str] = {}

    def _highlight_block(match: re.Match[str]) -> str:
        lang = (match.group(1) or "").strip()
        code = match.group(2).rstrip("\n")
        placeholder = f"@@CODEBLOCK{len(code_placeholders)}@@"

        rendered_code = _format_code_with_pygments(code, lang)
        lang_badge = html.escape(lang.upper()) if lang else "CODE"
        block_html = (
            '<div style="background-color:#0B0F19; border:1px solid #263044; '
            'padding:6px 8px; margin:4px 0;">'
            f'<div style="color:#64748B; font-size:10px; font-weight:600; '
            f'margin-bottom:3px;">{lang_badge}</div>'
            f"{rendered_code}"
            "</div>"
        )
        code_placeholders[placeholder] = block_html
        return placeholder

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

    for placeholder, block_html in code_placeholders.items():
        html_body = html_body.replace(f"<p>{placeholder}</p>", block_html)
        html_body = html_body.replace(placeholder, block_html)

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
    """Подсвечивает блок кода через Pygments с inline-стилями."""
    try:
        from pygments import highlight
        from pygments.formatters import HtmlFormatter
        from pygments.lexers import TextLexer, get_lexer_by_name, guess_lexer

        lexer = None
        if lang:
            try:
                lexer = get_lexer_by_name(lang)
            except Exception:
                lexer = None
        if lexer is None:
            try:
                lexer = guess_lexer(code)
            except Exception:
                lexer = TextLexer()

        formatter = HtmlFormatter(
            noclasses=True,
            style="monokai",
            nowrap=False,
            prestyles=(
                "margin:0; padding:0; background:transparent; "
                "font-family:Consolas, 'Cascadia Code', monospace; font-size:11.5px;"
            ),
        )
        return highlight(code, lexer, formatter)
    except Exception:
        escaped = html.escape(code)
        return (
            '<pre style="margin:0; color:#E2E8F0; '
            'font-family:Consolas, monospace; font-size:11.5px;">'
            f"{escaped}</pre>"
        )


class ThoughtInput(QPlainTextEdit):
    """Компактное поле ввода вопроса: Enter отправляет, Shift+Enter — перенос строки."""

    submit_requested = pyqtSignal()
    activity_detected = pyqtSignal()

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setPlaceholderText("Спросите что-нибудь... (Enter — отправить)")
        self.setFixedHeight(42)
        self.setTabChangesFocus(True)
        self.textChanged.connect(self.activity_detected.emit)

    def keyPressEvent(self, event: QKeyEvent) -> None:  # noqa: N802
        self.activity_detected.emit()
        if event.key() in (Qt.Key.Key_Return, Qt.Key.Key_Enter):
            if event.modifiers() & Qt.KeyboardModifier.ShiftModifier:
                super().keyPressEvent(event)
                return
            event.accept()
            self.submit_requested.emit()
            return
        if event.key() == Qt.Key.Key_Escape:
            top = self.window()
            if top is not None:
                top.hide()
            event.accept()
            return
        super().keyPressEvent(event)


class ChatWindow(QWidget):
    """
    Компактный «Пузырь раздумий» рядом с персонажем на рабочем столе.

    Сохраняет совместимый с main.py интерфейс сигналов и методов:
    - emotion_changed(str, int) — эмоция и задержка автосброса в IDLE (мс);
    - usage_updated(int, int, float)
    - open_hub_requested()
    - model_changed(str)
    """

    emotion_changed = pyqtSignal(str, int)
    usage_updated = pyqtSignal(int, int, float)
    open_hub_requested = pyqtSignal()
    model_changed = pyqtSignal(str)

    BUBBLE_WIDTH = 340
    TAIL_MARGIN = 22
    SECONDS_PER_CHAR = 0.05
    MIN_AUTOHIDE_MS = 1000
    # Через сколько миллисекунд после ответа персонаж возвращается в IDLE
    EMOTION_AUTO_RESET_MS = 2000

    def __init__(self, config: ConfigManager, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.config = config

        self._history: list[dict[str, str]] = []
        self._worker: AIChatWorker | None = None
        self._pending_clipboard_text: str = ""
        self._last_pet_rect: QRect | None = None

        self._session_input_tokens: int = 0
        self._session_output_tokens: int = 0
        self._session_cost: float = 0.0

        # Таймер автоскрытия пузыря после ответа (0,05 сек * кол-во символов)
        self._auto_hide_timer = QTimer(self)
        self._auto_hide_timer.setSingleShot(True)
        self._auto_hide_timer.timeout.connect(self._fade_out_and_hide)

        self._fade_anim: QPropertyAnimation | None = None
        self._nudge_anim: QPropertyAnimation | None = None

        self._setup_window_flags()
        self._build_ui()
        self.sync_from_config()

    def _setup_window_flags(self) -> None:
        self.setWindowFlags(
            Qt.WindowType.FramelessWindowHint
            | Qt.WindowType.Tool
            | Qt.WindowType.WindowStaysOnTopHint
        )
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)
        self.setFixedWidth(self.BUBBLE_WIDTH)

    def _build_ui(self) -> None:
        outer = QVBoxLayout(self)
        # Нижний отступ оставляем под кружочки «хвостика» пузыря раздумий
        outer.setContentsMargins(8, 8, 8, self.TAIL_MARGIN)
        outer.setSpacing(0)

        self._card = QFrame(self)
        self._card.setObjectName("ThoughtCard")
        self._card.setStyleSheet(
            """
            QFrame#ThoughtCard {
                background-color: transparent;
                border: none;
            }
            QLabel {
                color: #F1F5F9;
                background: transparent;
            }
            QPlainTextEdit {
                background-color: #0B1120;
                color: #F8FAFC;
                border: 1px solid #2A3854;
                border-radius: 12px;
                padding: 7px 10px;
                font-family: "Segoe UI", Arial, sans-serif;
                font-size: 13px;
                selection-background-color: #2563EB;
            }
            QPlainTextEdit:focus {
                border-color: #38BDF8;
            }
            QPushButton {
                background-color: #1E293B;
                color: #E2E8F0;
                border: 1px solid #334155;
                border-radius: 9px;
                padding: 5px 10px;
                font-family: "Segoe UI", Arial, sans-serif;
                font-size: 12px;
                font-weight: 600;
            }
            QPushButton:hover {
                background-color: #2B3B55;
            }
            QPushButton#SendBtn {
                background-color: #2563EB;
                border-color: #3B82F6;
                color: #FFFFFF;
                border-radius: 12px;
                font-weight: 700;
            }
            QPushButton#SendBtn:hover {
                background-color: #1D4ED8;
            }
            QPushButton#SendBtn:disabled {
                background-color: #1E293B;
                color: #64748B;
                border-color: #334155;
            }
            QPushButton#CloseBtn {
                background: transparent;
                border: none;
                color: #94A3B8;
                font-size: 15px;
                font-weight: 700;
                padding: 0px;
            }
            QPushButton#CloseBtn:hover {
                color: #F8FAFC;
            }
            QScrollArea {
                background: transparent;
                border: none;
            }
            QScrollBar:vertical {
                background: transparent;
                width: 6px;
                margin: 2px 0;
            }
            QScrollBar::handle:vertical {
                background: #334155;
                border-radius: 3px;
                min-height: 20px;
            }
            QScrollBar::add-line:vertical, QScrollBar::sub-line:vertical {
                height: 0px;
            }
            """
        )

        card_layout = QVBoxLayout(self._card)
        card_layout.setContentsMargins(14, 10, 14, 12)
        card_layout.setSpacing(8)

        # Компактная шапка пузыря
        header = QHBoxLayout()
        header.setSpacing(6)
        self._title_lbl = QLabel("Мысли питомца")
        self._title_lbl.setStyleSheet(
            "color: #94A3B8; font-size: 11px; font-weight: 700;"
        )
        header.addWidget(self._title_lbl, stretch=1)

        close_btn = QPushButton("×")
        close_btn.setObjectName("CloseBtn")
        close_btn.setFixedSize(22, 22)
        close_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        close_btn.setToolTip("Скрыть пузырь (Esc)")
        close_btn.clicked.connect(self.hide)
        header.addWidget(close_btn)
        card_layout.addLayout(header)

        # Плашка быстрого действия с буфером обмена (появляется только по клику на лампочку)
        self._clipboard_bar = QFrame(self._card)
        self._clipboard_bar.setVisible(False)
        self._clipboard_bar.setStyleSheet(
            "QFrame { background-color: #172033; border: 1px solid #334155; border-radius: 10px; }"
        )
        cb_layout = QVBoxLayout(self._clipboard_bar)
        cb_layout.setContentsMargins(8, 6, 8, 6)
        cb_layout.setSpacing(6)

        self._clipboard_preview = QLabel("")
        self._clipboard_preview.setWordWrap(True)
        self._clipboard_preview.setStyleSheet("color: #CBD5E1; font-size: 11px;")
        cb_layout.addWidget(self._clipboard_preview)

        cb_btns = QHBoxLayout()
        cb_btns.setSpacing(6)
        explain_btn = QPushButton("Объяснить")
        explain_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        explain_btn.clicked.connect(lambda: self._run_clipboard_action("explain"))

        translate_btn = QPushButton("Перевести")
        translate_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        translate_btn.clicked.connect(lambda: self._run_clipboard_action("translate"))

        cancel_cb_btn = QPushButton("Отмена")
        cancel_cb_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        cancel_cb_btn.clicked.connect(self._dismiss_clipboard_offer)

        cb_btns.addWidget(explain_btn)
        cb_btns.addWidget(translate_btn)
        cb_btns.addWidget(cancel_cb_btn)
        cb_layout.addLayout(cb_btns)
        card_layout.addWidget(self._clipboard_bar)

        # Область ответа нейросети (показывается, когда есть ответ или идёт генерация)
        self._answer_scroll = QScrollArea(self._card)
        self._answer_scroll.setWidgetResizable(True)
        self._answer_scroll.setHorizontalScrollBarPolicy(
            Qt.ScrollBarPolicy.ScrollBarAlwaysOff
        )
        self._answer_scroll.setMaximumHeight(240)
        self._answer_scroll.setVisible(False)
        self._answer_scroll.viewport().setStyleSheet("background: transparent;")

        self._answer_label = QLabel("")
        self._answer_label.setWordWrap(True)
        self._answer_label.setTextFormat(Qt.TextFormat.RichText)
        self._answer_label.setTextInteractionFlags(
            Qt.TextInteractionFlag.TextSelectableByMouse
            | Qt.TextInteractionFlag.LinksAccessibleByMouse
        )
        self._answer_label.setOpenExternalLinks(True)
        self._answer_label.setStyleSheet(
            "color: #F1F5F9; font-size: 13px; line-height: 1.45; padding: 2px 2px;"
        )
        self._answer_scroll.setWidget(self._answer_label)
        card_layout.addWidget(self._answer_scroll)

        # Строка ввода вопроса
        input_row = QHBoxLayout()
        input_row.setSpacing(6)

        self._input = ThoughtInput(self._card)
        self._input.submit_requested.connect(self._on_send_clicked)
        self._input.activity_detected.connect(self._cancel_auto_hide)
        input_row.addWidget(self._input, stretch=1)

        self._send_btn = QPushButton("→")
        self._send_btn.setObjectName("SendBtn")
        self._send_btn.setFixedSize(42, 42)
        self._send_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        self._send_btn.setToolTip("Отправить вопрос")
        self._send_btn.clicked.connect(self._on_send_clicked)
        input_row.addWidget(self._send_btn)

        card_layout.addLayout(input_row)
        outer.addWidget(self._card)

    def paintEvent(self, event: QPaintEvent) -> None:  # noqa: N802
        """Рисует облачко пузыря раздумий с мягкой рамкой и кружочками хвостика."""
        del event
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)

        bubble_rect = QRectF(
            6.0,
            6.0,
            self.width() - 12.0,
            self.height() - self.TAIL_MARGIN - 6.0,
        )

        # Основное тело пузыря раздумий
        painter.setPen(QPen(QColor("#334155"), 1.6))
        painter.setBrush(QColor(15, 23, 42, 242))
        painter.drawRoundedRect(bubble_rect, 20.0, 20.0)

        # Два маленьких кружочка-мысли под пузырём, ведущие к персонажу
        tail_x = bubble_rect.center().x()
        base_y = bubble_rect.bottom()
        painter.setPen(QPen(QColor("#334155"), 1.3))
        painter.setBrush(QColor(15, 23, 42, 238))
        painter.drawEllipse(QPointF(tail_x - 4.0, base_y + 7.0), 5.5, 5.5)
        painter.drawEllipse(QPointF(tail_x + 4.0, base_y + 15.5), 3.3, 3.3)
        painter.end()

    # --- Управление отображением и позиционированием ---

    def sync_from_config(self) -> None:
        """Обновляет заголовок пузыря при смене модели в Хабе."""
        model = str(self.config.api.get("model", "")).strip()
        self._title_lbl.setText(f"Мысли • {model}" if model else "Мысли питомца")

    def toggle_near_pet(self, pet_rect: QRect) -> None:
        """Показывает или скрывает пузырь раздумий рядом с персонажем."""
        if self.isVisible():
            self._cancel_auto_hide()
            self.hide()
            return
        self.show_near_pet(pet_rect)

    def show_near_pet(self, pet_rect: QRect) -> None:
        """Плавно открывает пузырь раздумий над персонажем и ставит фокус на ввод."""
        self._cancel_auto_hide()
        self._last_pet_rect = QRect(pet_rect)
        self._resize_to_fit()
        self.position_near_pet(pet_rect)

        self.setWindowOpacity(0.0)
        self.show()
        self.raise_()
        self.activateWindow()
        self._input.setFocus()

        self._fade_anim = QPropertyAnimation(self, b"windowOpacity", self)
        self._fade_anim.setDuration(150)
        self._fade_anim.setStartValue(0.0)
        self._fade_anim.setEndValue(1.0)
        self._fade_anim.setEasingCurve(QEasingCurve.Type.OutCubic)
        self._fade_anim.start()

    def _fade_out_and_hide(self) -> None:
        """Плавно скрывает пузырь по истечении таймера чтения."""
        if not self.isVisible():
            return
        self._fade_anim = QPropertyAnimation(self, b"windowOpacity", self)
        self._fade_anim.setDuration(260)
        self._fade_anim.setStartValue(self.windowOpacity())
        self._fade_anim.setEndValue(0.0)
        self._fade_anim.setEasingCurve(QEasingCurve.Type.InCubic)
        self._fade_anim.finished.connect(self._finish_auto_hide)
        self._fade_anim.start()

    def _finish_auto_hide(self) -> None:
        self.hide()
        self.setWindowOpacity(1.0)

    def _cancel_auto_hide(self) -> None:
        self._auto_hide_timer.stop()
        if self._fade_anim is not None and self._fade_anim.state() == QPropertyAnimation.State.Running:
            self._fade_anim.stop()
            self.setWindowOpacity(1.0)

    def _resize_to_fit(self) -> None:
        """Подгоняет высоту пузыря под текущее содержимое (только поле ввода или с ответом)."""
        if self._answer_scroll.isVisible():
            self._answer_label.adjustSize()
            doc_h = self._answer_label.sizeHint().height() + 12
            self._answer_scroll.setFixedHeight(max(36, min(220, doc_h)))
        self.adjustSize()
        if self._last_pet_rect is not None and self.isVisible():
            self.position_near_pet(self._last_pet_rect)

    def position_near_pet(self, pet_rect: QRect) -> None:
        """Позиционирует пузырь раздумий над персонажем в пределах видимой области экрана."""
        self._last_pet_rect = QRect(pet_rect)
        screen = QGuiApplication.screenAt(pet_rect.center()) or QGuiApplication.primaryScreen()
        if screen is None:
            return
        avail = screen.availableGeometry()

        w, h = self.width(), self.height()
        # Привязываемся к реальной макушке спрайта (pet_rect — визуальные границы
        # персонажа без прозрачных отступов окна оверлея), отступ всего 12 px.
        x = pet_rect.center().x() - w // 2
        y = pet_rect.top() - h - 12

        # Если сверху не хватает места — показываем слева/справа от персонажа
        if y < avail.top() + 8:
            y = max(avail.top() + 8, pet_rect.center().y() - h // 2)
            if pet_rect.left() - w - 8 >= avail.left():
                x = pet_rect.left() - w - 8
            else:
                x = pet_rect.right() + 8

        x = max(avail.left() + 8, min(x, avail.right() - w - 8))
        y = max(avail.top() + 8, min(y, avail.bottom() - h - 8))
        self.move(x, y)

    def nudge_aside(self) -> None:
        """Лёгкий толчок пузыря в «Режиме вредины»."""
        if not self.isVisible():
            return
        dx = random.choice([-28, 28])
        dy = random.randint(-12, 12)
        start = self.pos()
        target = QPoint(start.x() + dx, start.y() + dy)

        self._nudge_anim = QPropertyAnimation(self, b"pos", self)
        self._nudge_anim.setDuration(240)
        self._nudge_anim.setStartValue(start)
        self._nudge_anim.setEndValue(target)
        self._nudge_anim.setEasingCurve(QEasingCurve.Type.OutBack)
        self._nudge_anim.start()

    # --- Буфер обмена (только по клику на лампочку) ---

    def offer_clipboard_text(self, text: str, pet_rect: QRect) -> None:
        """Предлагает объяснить или перевести текст из буфера обмена внутри пузыря."""
        self._pending_clipboard_text = text.strip()
        if not self._pending_clipboard_text:
            return
        snippet = self._pending_clipboard_text.replace("\n", " ")
        if len(snippet) > 95:
            snippet = snippet[:92] + "..."
        self._clipboard_preview.setText(f"Буфер: «{snippet}»")
        self._clipboard_bar.setVisible(True)
        self.show_near_pet(pet_rect)

    def _dismiss_clipboard_offer(self) -> None:
        self._pending_clipboard_text = ""
        self._clipboard_bar.setVisible(False)
        self._resize_to_fit()

    def _run_clipboard_action(self, mode: str) -> None:
        text = self._pending_clipboard_text
        self._dismiss_clipboard_offer()
        if not text:
            return
        if mode == "explain":
            prompt = f"Объясни кратко и понятно следующий текст:\n\n{text}"
        else:
            prompt = f"Переведи на русский язык следующий текст:\n\n{text}"
        self._send_user_message(prompt)

    # --- Отправка вопроса и генерация ответа ---

    def _on_send_clicked(self) -> None:
        text = self._input.toPlainText().strip()
        if not text:
            return
        self._input.clear()
        self._send_user_message(text)

    def _send_user_message(self, user_text: str) -> None:
        if self._worker is not None and self._worker.isRunning():
            return

        self._cancel_auto_hide()
        self._history.append({"role": "user", "content": user_text})
        # Держим компактный контекст последних сообщений
        if len(self._history) > 12:
            self._history = self._history[-12:]

        self._set_busy(True)
        self._answer_label.setText(
            '<span style="color:#94A3B8; font-style:italic;">Думаю...</span>'
        )
        self._answer_scroll.setVisible(True)
        self._resize_to_fit()

        # Любая ошибка на этом этапе не должна скрывать персонажа с рабочего стола
        try:
            # 0 мс — эмоция размышления держится всё время генерации ответа
            self.emotion_changed.emit(EMOTION_THINKING, 0)

            api = self.config.api
            persona = self.config.persona
            worker = AIChatWorker(
                base_url=str(api.get("base_url", "")),
                api_key=str(api.get("api_key", "")),
                model=str(api.get("model", "")),
                system_prompt=str(persona.get("system_prompt", "")),
                grumpy_mode=bool(persona.get("grumpy_mode", False)),
                messages=list(self._history),
                context_limit=int(api.get("context_limit", 16) or 16),
                parent=self,
            )
            worker.response_ready.connect(self._on_ai_response)
            worker.error_occurred.connect(self._on_ai_error)
            worker.finished.connect(self._on_worker_finished)

            # Держим ссылку на поток в атрибуте, чтобы сборщик мусора Python
            # не уничтожил QThread во время выполнения запроса.
            self._worker = worker
            worker.start()
        except Exception as exc:  # noqa: BLE001
            self._worker = None
            self._set_busy(False)
            self._on_ai_error(f"Не удалось запустить запрос: {exc}")

    def _set_busy(self, busy: bool) -> None:
        self._send_btn.setDisabled(busy)
        self._input.setReadOnly(busy)

    def _on_ai_response(self, response: ChatResponse) -> None:
        try:
            reply_text = (response.text or "").strip()
            self._history.append({"role": "assistant", "content": reply_text})

            self._answer_label.setText(render_markdown_to_html(reply_text))
            self._answer_scroll.setVisible(True)
            self._resize_to_fit()

            # Учёт токенов и стоимости для статистики в Хабе
            self._session_input_tokens += int(response.input_tokens or 0)
            self._session_output_tokens += int(response.output_tokens or 0)
            self._session_cost += self.config.calculate_cost(
                int(response.input_tokens or 0),
                int(response.output_tokens or 0),
            )
            self.usage_updated.emit(
                self._session_input_tokens,
                self._session_output_tokens,
                self._session_cost,
            )

            # Передаём эмоцию персонажу. Через 2 секунды после ответа overlay
            # автоматически вернёт персонажа в спокойное состояние IDLE.
            self.emotion_changed.emit(
                response.emotion or EMOTION_IDLE,
                self.EMOTION_AUTO_RESET_MS,
            )

            # Автоскрытие пузыря спустя 0,05 секунд * кол-во символов
            hide_delay_ms = max(
                self.MIN_AUTOHIDE_MS,
                int(round(len(reply_text) * self.SECONDS_PER_CHAR * 1000)),
            )
            self._auto_hide_timer.start(hide_delay_ms)
        except Exception as exc:  # noqa: BLE001
            self._on_ai_error(f"Ошибка обработки ответа: {exc}")

    def _on_ai_error(self, error_text: str) -> None:
        """Показывает текст ошибки прямо внутри пузыря, не скрывая персонажа."""
        try:
            safe_err = html.escape(str(error_text)).replace("\n", "<br>")
            self._answer_label.setText(
                f'<span style="color:#FCA5A5;">Ошибка: {safe_err}</span>'
            )
            self._answer_scroll.setVisible(True)
            self._resize_to_fit()

            # Показываем эмоцию злости на 2 секунды (overlay сам вернёт в IDLE)
            self.emotion_changed.emit(EMOTION_ANGRY, self.EMOTION_AUTO_RESET_MS)

            hide_delay_ms = max(
                self.MIN_AUTOHIDE_MS,
                int(round(len(str(error_text)) * self.SECONDS_PER_CHAR * 1000)),
            )
            self._auto_hide_timer.start(hide_delay_ms)
        except Exception:  # noqa: BLE001
            # Ошибка отображения не должна ронять приложение
            pass

    def _on_worker_finished(self) -> None:
        self._set_busy(False)
        if self._worker is not None:
            self._worker.deleteLater()
            self._worker = None
        if self.isVisible():
            self._input.setFocus()

    def stop_background_tasks(self) -> None:
        """Корректно завершает фоновый поток и таймеры при выходе."""
        self._cancel_auto_hide()
        if self._worker is not None and self._worker.isRunning():
            self._worker.quit()
            self._worker.wait(1500)
            self._worker = None
