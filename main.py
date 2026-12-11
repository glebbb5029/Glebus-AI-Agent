"""
Точка входа приложения Glebus AI-Agent (Desktop AI Pet для Windows 10/11).

Координирует работу всех модулей:
- ConfigManager (config.py) — автоматическое хранение настроек в config.json;
- HubWindow (hub_window.py) — главное окно настроек и управления;
- PetOverlay (overlay.py) — прозрачный персонаж поверх всех окон;
- ChatWindow (chat_window.py) — компактный диалог с ИИ-моделью;
- QSystemTrayIcon — сворачивание Хаба в системный трей Windows;
- Локальный наблюдатель буфера обмена с защитой от паролей и токенов.
"""

from __future__ import annotations

import sys
import traceback

from PyQt6.QtCore import QObject, Qt
from PyQt6.QtGui import QAction
from PyQt6.QtWidgets import QApplication, QMenu, QSystemTrayIcon

from chat_window import ChatWindow
from config import ConfigManager, is_safe_clipboard_text
from hub_window import HubWindow
from overlay import PetOverlay, create_app_icon


class DesktopAIPetApp(QObject):
    """Главный контроллер, связывающий Хаб, оверлей, чат, трей и буфер обмена."""

    def __init__(self, qt_app: QApplication) -> None:
        super().__init__()
        self.qt_app = qt_app
        self.config = ConfigManager()

        # Единая векторная иконка для окон и системного трея
        self.app_icon = create_app_icon(64)
        self.qt_app.setWindowIcon(self.app_icon)

        # Создаём три ключевых окна приложения
        self.hub = HubWindow(self.config)
        self.overlay = PetOverlay(self.config)
        self.chat = ChatWindow(self.config)

        # Храним последний обработанный текст буфера, чтобы исключить дублирующиеся события Windows
        self._last_clipboard_seen: str = ""
        self._pet_launched: bool = False

        # Настраиваем иконку в системном трее
        self.tray = QSystemTrayIcon(self.app_icon, self)
        self.tray.setToolTip("Glebus AI-Agent — Настольный ИИ-помощник")
        self._setup_tray_menu()
        self.tray.activated.connect(self._on_tray_activated)
        self.tray.show()

        self._connect_signals()
        self._setup_clipboard_watcher()

    def _setup_tray_menu(self) -> None:
        menu = QMenu()

        act_hub = QAction("Открыть настройки (Хаб)", self)
        act_hub.triggered.connect(self.show_hub)
        menu.addAction(act_hub)

        act_chat = QAction("Открыть / скрыть чат", self)
        act_chat.triggered.connect(self.toggle_chat)
        menu.addAction(act_chat)

        act_pet = QAction("Показать / скрыть персонажа", self)
        act_pet.triggered.connect(self.toggle_overlay)
        menu.addAction(act_pet)

        menu.addSeparator()

        act_quit = QAction("Выход", self)
        act_quit.triggered.connect(self.quit_app)
        menu.addAction(act_quit)

        self.tray.setContextMenu(menu)

    def _connect_signals(self) -> None:
        # Изменения в Хабе моментально применяются к оверлею и окну чата
        self.hub.settings_changed.connect(self._on_settings_changed)
        self.hub.launch_pet_requested.connect(self.launch_pet_to_desktop)
        self.hub.hide_all_pets_requested.connect(self.hide_all_desktop_agents)
        self.hub.exit_requested.connect(self.quit_app)

        # Взаимодействие с персонажем на рабочем столе
        self.overlay.clicked.connect(self.toggle_chat)
        self.overlay.open_hub_requested.connect(self.show_hub)
        self.overlay.quit_requested.connect(self.quit_app)
        self.overlay.clipboard_action_requested.connect(self._on_clipboard_bulb_clicked)
        self.overlay.position_changed.connect(self._on_pet_moved)
        self.overlay.grumpy_nudge_chat_requested.connect(self.chat.nudge_aside)

        # Обратная связь из окна чата в оверлей и Хаб
        self.chat.emotion_changed.connect(self.overlay.set_emotion)
        self.chat.usage_updated.connect(self.hub.update_session_stats)
        self.chat.open_hub_requested.connect(self.show_hub)
        self.chat.model_changed.connect(self.hub.sync_selected_model)

    def _setup_clipboard_watcher(self) -> None:
        clipboard = self.qt_app.clipboard()
        if clipboard is not None:
            # Запоминаем текущее содержимое буфера при старте, чтобы не реагировать на старый текст
            self._last_clipboard_seen = clipboard.text() or ""
            clipboard.dataChanged.connect(self._on_clipboard_changed)

    def start(self) -> None:
        """При запуске приложения открывает главное окно настроек (Хаб)."""
        self.hub.show()
        self.hub.raise_()
        self.hub.activateWindow()

    def launch_pet_to_desktop(self) -> None:
        """Запускает персонажа на рабочий стол и сворачивает Хаб в системный трей."""
        self._pet_launched = True
        self.hub.set_tray_active(True)
        self.overlay.apply_config()
        self.chat.sync_from_config()

        self.hub.hide()
        self.overlay.show()
        self.overlay.raise_()

        if QSystemTrayIcon.supportsMessages():
            self.tray.showMessage(
                "Glebus AI-Agent запущен",
                "Хаб свёрнут в системный трей. Кликните по персонажу, чтобы открыть чат.",
                QSystemTrayIcon.MessageIcon.Information,
                3200,
            )

    def show_hub(self) -> None:
        """Открывает главное окно настроек из трея или контекстного меню персонажа."""
        self.hub.load_values_from_config()
        self.hub.showNormal()
        self.hub.raise_()
        self.hub.activateWindow()

    def hide_all_desktop_agents(self) -> None:
        """Убирает всех присутствующих на рабочем столе агентов и пузыри раздумий."""
        self.chat.stop_background_tasks()
        self.chat.hide()
        self.overlay.hide()
        self.hub.set_tray_active(False)

    def toggle_overlay(self) -> None:
        if self.overlay.isVisible():
            self.overlay.hide()
            self.chat.hide()
        else:
            self.overlay.show()
            self.overlay.raise_()

    def toggle_chat(self) -> None:
        if not self.overlay.isVisible():
            self.overlay.show()
        self.chat.toggle_near_pet(self.overlay.pet_global_rect())

    def _on_settings_changed(self) -> None:
        self.overlay.apply_config()
        self.chat.sync_from_config()

    def _on_pet_moved(self) -> None:
        if self.chat.isVisible():
            self.chat.position_near_pet(self.overlay.pet_global_rect())

    def _on_clipboard_changed(self) -> None:
        """
        Локальная реакция на изменение буфера обмена:
        - Работает ТОЛЬКО если пользователь явно включил опцию в блоке «Приватность»;
        - Работает только когда персонаж отображается на рабочем столе;
        - Пропускает текст через фильтр is_safe_clipboard_text (длина > 15 и защита от паролей);
        - Показывает значок лампочки на 5 секунд (без отправки данных в сеть).
        """
        if not bool(self.config.privacy.get("clipboard_enabled", False)):
            return
        if not self.overlay.isVisible():
            return

        clipboard = self.qt_app.clipboard()
        if clipboard is None:
            return

        text = clipboard.text() or ""
        if not text or text == self._last_clipboard_seen:
            return
        self._last_clipboard_seen = text

        if is_safe_clipboard_text(text):
            self.overlay.show_clipboard_hint(text)

    def _on_clipboard_bulb_clicked(self, text: str) -> None:
        """При клике по лампочке открывает чат с кнопками подтверждения действия."""
        self.chat.offer_clipboard_text(text, self.overlay.pet_global_rect())

    def _on_tray_activated(self, reason: QSystemTrayIcon.ActivationReason) -> None:
        if reason in (
            QSystemTrayIcon.ActivationReason.Trigger,
            QSystemTrayIcon.ActivationReason.DoubleClick,
        ):
            self.show_hub()

    def quit_app(self) -> None:
        """Корректно завершает фоновые потоки, сохраняет настройки и закрывает программу."""
        self.chat.stop_background_tasks()
        self.config.save()
        self.tray.hide()
        self.chat.close()
        self.overlay.close()
        self.hub.set_tray_active(False)
        self.hub.close()
        self.qt_app.quit()


def _install_exception_guard() -> None:
    """
    PyQt6 аварийно завершает процесс при необработанном исключении внутри слота.
    Перехватываем такие ошибки, чтобы персонаж никогда не исчезал с рабочего стола
    из-за единичного сбоя в обработчике события.
    """

    def _hook(exc_type, exc_value, exc_tb) -> None:
        if issubclass(exc_type, KeyboardInterrupt):
            sys.__excepthook__(exc_type, exc_value, exc_tb)
            return
        traceback.print_exception(exc_type, exc_value, exc_tb)

    sys.excepthook = _hook


def main() -> int:
    _install_exception_guard()

    # Корректная обработка дробного масштабирования Windows 10/11 (125%, 150%, 200%)
    QApplication.setHighDpiScaleFactorRoundingPolicy(
        Qt.HighDpiScaleFactorRoundingPolicy.PassThrough
    )

    qt_app = QApplication(sys.argv)
    qt_app.setApplicationName("Glebus AI-Agent")
    qt_app.setOrganizationName("GlebusOpenSource")
    # Не закрываем приложение при сворачивании Хаба в системный трей
    qt_app.setQuitOnLastWindowClosed(False)

    controller = DesktopAIPetApp(qt_app)
    controller.start()
    return qt_app.exec()


if __name__ == "__main__":
    sys.exit(main())
