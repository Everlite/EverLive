#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""MainWindow UI construction: header, stage, telemetry deck, and Video & Audio tab."""

import os
from typing import Optional

from viewer_settings import (
    _ev,
    EDID_PROFILES,
    ASPECT_OPTIONS,
    ElidingLabel,
    FRAMEGEN_BACKEND_OPTIONS,
    FRAMEGEN_OPTIONS,
    HUD_PROTECT_OPTIONS,
    IconButton,
    MODEL_NAMES,
    QAbstractSpinBox,
    QCheckBox,
    QColor,
    QComboBox,
    QDesktopServices,
    QDoubleSpinBox,
    QFont,
    QFontMetrics,
    QFrame,
    QGridLayout,
    QGuiApplication,
    QHBoxLayout,
    QIcon,
    QLabel,
    QListView,
    QPainter,
    QPen,
    QPixmap,
    QPoint,
    QPushButton,
    QRectF,
    QScrollArea,
    QSize,
    QSizePolicy,
    QSlider,
    QStackedWidget,
    QStyle,
    QStyledItemDelegate,
    QTextEdit,
    QUrl,
    QVBoxLayout,
    QWidget,
    Qt,
    SCALE_OPTIONS,
    SegmentedControl,
    StatusChip,
    ToggleRow,
    __version__,
    card_display_name,
    card_picker_label,
    card_profile,
    card_selection_id,
    card_slot_tag,
    detect_capture_cards,
    everlive_cam,
    format_card_switcher_item,
    load_settings,
    ui_theme,
)
from viewer_audio import PRESETS
from viewer_preview import NoSignalCanvas, PipPreview
from viewer_telemetry import VeyraMetricBar, VeyraPerfOrb, VeyraSparkline, VeyraStatusLight


if QComboBox is not None and QStyledItemDelegate is not None:

    class _BreadcrumbCardDelegate(QStyledItemDelegate):
        """Render clean card rows with status dot, primary label, and slot pill."""

        ROW_H = 32

        @staticmethod
        def _mono_font(base: QFont) -> QFont:
            mono = QFont(base)
            family = getattr(ui_theme, "MONO_FAMILY", "") or "JetBrains Mono"
            mono.setFamily(family)
            mono.setStyleHint(QFont.Monospace)
            mono.setBold(False)
            mono.setPixelSize(11)
            return mono

        @staticmethod
        def _label_font(base: QFont) -> QFont:
            lbl = QFont(base)
            lbl.setPixelSize(13)
            lbl.setWeight(QFont.DemiBold)
            return lbl

        def _row_parts(self, index) -> tuple[str, str]:
            primary = index.data(_BreadcrumbCardCombo.PRIMARY_LABEL_ROLE)
            slot = index.data(_BreadcrumbCardCombo.SLOT_TAG_ROLE)
            if primary:
                return str(primary), str(slot or "")
            return str(index.data(Qt.DisplayRole) or ""), str(slot or "")

        def sizeHint(self, option, index):  # noqa: N802 (Qt casing)
            primary, slot = self._row_parts(index)
            lbl_fm = QFontMetrics(self._label_font(option.font))
            w = 10 + 7 + 8 + lbl_fm.horizontalAdvance(primary) + 10
            if slot:
                mono_fm = QFontMetrics(self._mono_font(option.font))
                w += 16 + mono_fm.horizontalAdvance(slot) + 12
            return QSize(max(w, 220), self.ROW_H)

        def paint(self, painter, option, index):  # noqa: N802 (Qt casing)
            painter.save()
            painter.setRenderHint(QPainter.Antialiasing, True)
            r = QRectF(option.rect)

            is_hover = bool(option.state & QStyle.State_MouseOver)
            is_selected = bool(option.state & QStyle.State_Selected)
            is_active = bool(index.data(_BreadcrumbCardCombo.IS_ACTIVE_ROLE))
            is_warn = bool(index.data(_BreadcrumbCardCombo.STATUS_WARN_ROLE))

            if is_hover:
                painter.setPen(Qt.NoPen)
                painter.setBrush(QColor(59, 91, 140, 108))
                painter.drawRoundedRect(r, 5.0, 5.0)
            elif is_selected or is_active:
                painter.setPen(Qt.NoPen)
                painter.setBrush(QColor(59, 91, 140, 77))
                painter.drawRoundedRect(r, 5.0, 5.0)

            dot_color = (
                ui_theme.WARN if is_warn else (ui_theme.MINT if is_active else ui_theme.TEXT_DIM)
            )
            dot_y = r.top() + (r.height() - 7.0) / 2.0
            painter.setPen(Qt.NoPen)
            painter.setBrush(QColor(dot_color))
            painter.drawEllipse(QRectF(r.left() + 10.0, dot_y, 7.0, 7.0))

            primary, slot = self._row_parts(index)
            text_left = r.left() + 25.0
            text_right = r.right() - 10.0
            if slot:
                mono = self._mono_font(option.font)
                mono_fm = QFontMetrics(mono)
                pill_h = 20.0
                pill_w = float(mono_fm.horizontalAdvance(slot) + 12)
                pill_x = r.right() - 10.0 - pill_w
                pill_y = r.top() + (r.height() - pill_h) / 2.0
                pill_rect = QRectF(pill_x, pill_y, pill_w, pill_h)
                painter.setBrush(QColor(ui_theme.SURFACE_SUNKEN))
                painter.setPen(QPen(QColor(ui_theme.BORDER), 1.0))
                painter.drawRoundedRect(pill_rect, 4.0, 4.0)
                painter.setFont(mono)
                painter.setPen(QColor(ui_theme.TEXT_MUTED))
                painter.drawText(pill_rect, int(Qt.AlignCenter), slot)
                text_right = pill_x - 12.0

            lbl_font = self._label_font(option.font)
            lbl_fm = QFontMetrics(lbl_font)
            avail_w = max(20, int(text_right - text_left))
            elided = lbl_fm.elidedText(primary, Qt.ElideRight, avail_w)
            fg_role = index.data(Qt.ForegroundRole)
            if isinstance(fg_role, QColor) and fg_role.name().lower() in (
                ui_theme.DANGER.lower(),
                ui_theme.WARN.lower(),
            ):
                text_color = fg_role
            elif is_hover or is_selected or is_active:
                text_color = QColor(ui_theme.ON_ACCENT)
            else:
                text_color = QColor(ui_theme.TEXT)
            painter.setFont(lbl_font)
            painter.setPen(text_color)
            painter.drawText(
                QRectF(text_left, r.top(), float(avail_w), r.height()),
                int(Qt.AlignVCenter | Qt.AlignLeft),
                elided,
            )
            painter.restore()

    class _BreadcrumbCardCombo(QComboBox):
        """Compact header card selector: 7px status dot, short name, and chevron-down.png."""

        COMPACT_LABEL_ROLE = Qt.UserRole + 101
        STATUS_WARN_ROLE = Qt.UserRole + 102
        PRIMARY_LABEL_ROLE = Qt.UserRole + 103
        SLOT_TAG_ROLE = Qt.UserRole + 104
        IS_ACTIVE_ROLE = Qt.UserRole + 105
        _chevron_pixmap = None

        @classmethod
        def _chevron(cls):
            if cls._chevron_pixmap is None:
                path = os.path.join(
                    os.path.dirname(os.path.abspath(__file__)),
                    "fonts",
                    "chevron-down.png",
                )
                pix = QPixmap(path)
                if not pix.isNull():
                    pix = pix.scaled(12, 12, Qt.KeepAspectRatio, Qt.SmoothTransformation)
                cls._chevron_pixmap = pix
            return cls._chevron_pixmap

        def __init__(self, parent=None):
            super().__init__(parent)
            self.setObjectName("sourceBreadcrumbCard")
            self.setFixedHeight(26)
            self.setCursor(Qt.PointingHandCursor)
            self.setFocusPolicy(Qt.StrongFocus)
            self.setSizePolicy(QSizePolicy.Fixed, QSizePolicy.Fixed)
            self.setAccessibleName("Capture Card")
            font = self.font()
            font.setPixelSize(13)
            font.setBold(True)
            self.setFont(font)

            view = QListView(self)
            view.setObjectName("sourceBreadcrumbPopup")
            view.setFrameShape(QFrame.NoFrame)
            view.setHorizontalScrollBarPolicy(Qt.ScrollBarAlwaysOff)
            view.setVerticalScrollBarPolicy(Qt.ScrollBarAsNeeded)
            view.setUniformItemSizes(True)
            view.setSpacing(0)
            view.setMouseTracking(True)
            view.setItemDelegate(_BreadcrumbCardDelegate(view))
            self.setView(view)
            self._popup_configured = False
            self.currentIndexChanged.connect(self._on_current_changed)

        def _on_current_changed(self, _index: int) -> None:
            self.updateGeometry()
            self.update()

        def set_item_meta(
            self,
            index: int,
            compact_label: str,
            *,
            warn: bool = False,
            primary_label: Optional[str] = None,
            slot_tag: Optional[str] = None,
            is_active: bool = False,
        ) -> None:
            if not 0 <= index < self.count():
                return
            self.setItemData(index, str(compact_label), self.COMPACT_LABEL_ROLE)
            self.setItemData(index, bool(warn), self.STATUS_WARN_ROLE)
            if primary_label is not None:
                self.setItemData(index, str(primary_label), self.PRIMARY_LABEL_ROLE)
            if slot_tag is not None:
                self.setItemData(index, str(slot_tag), self.SLOT_TAG_ROLE)
            self.setItemData(index, bool(is_active), self.IS_ACTIVE_ROLE)
            self.updateGeometry()
            self.update()

        def popup_content_size(self) -> QSize:
            """Compute tight popup size around the rendered card rows."""
            view = self.view()
            delegate = view.itemDelegate() if view is not None else None
            model = self.model()
            max_row_w = 216
            if delegate is not None and model is not None:
                from PySide6.QtWidgets import QStyleOptionViewItem

                item_opt = QStyleOptionViewItem()
                item_opt.font = self.font()
                for row in range(self.count()):
                    sz = delegate.sizeHint(item_opt, model.index(row, 0))
                    if sz.width() > max_row_w:
                        max_row_w = sz.width()
            frame_pad = 12  # 5px inner padding * 2 + 1px border * 2
            base_w = self.width() if self.isVisible() else self.sizeHint().width()
            w = max(base_w, min(520, max_row_w + frame_pad))
            if self.count() > 0:
                w = max(w, 240)
            visible_rows = max(1, min(self.count(), self.maxVisibleItems()))
            h = visible_rows * _BreadcrumbCardDelegate.ROW_H + frame_pad
            return QSize(w, h)

        def showPopup(self) -> None:  # noqa: N802 (Qt casing)
            view = self.view()
            popup_size = self.popup_content_size()
            if view is not None:
                view.setFixedWidth(popup_size.width())
                view.setMinimumHeight(popup_size.height())
                view.setMaximumHeight(popup_size.height())
                container = view.window()
                if (
                    container is not None
                    and container is not self.window()
                    and not self._popup_configured
                ):
                    flags = (
                        container.windowFlags() | Qt.FramelessWindowHint | Qt.NoDropShadowWindowHint
                    )
                    container.setWindowFlags(flags)
                    container.setAttribute(Qt.WA_TranslucentBackground, True)
                    container.setStyleSheet("background: transparent; border: none;")
                    if isinstance(container, QFrame):
                        container.setFrameShape(QFrame.NoFrame)
                    layout = container.layout()
                    if layout is not None:
                        layout.setContentsMargins(0, 0, 0, 0)
                        layout.setSpacing(0)
                    self._popup_configured = True

            super().showPopup()

            if view is not None:
                container = view.window()
                if container is not None and container is not self.window():
                    parent = self.parentWidget()
                    if parent is not None and parent.objectName() == "sourceGroup":
                        bottom_y = parent.mapToGlobal(QPoint(0, parent.height())).y()
                    else:
                        bottom_y = self.mapToGlobal(QPoint(0, self.height())).y()
                    left_x = self.mapToGlobal(QPoint(0, 0)).x()
                    pos = QPoint(left_x, bottom_y + 4)
                    if QGuiApplication is not None:
                        screen = QGuiApplication.screenAt(pos)
                        if screen is not None:
                            avail = screen.availableGeometry()
                            if pos.x() + popup_size.width() > avail.right() - 8:
                                pos.setX(
                                    max(avail.left() + 8, avail.right() - popup_size.width() - 8)
                                )
                            if pos.y() + popup_size.height() > avail.bottom() - 8:
                                top_y = (
                                    parent.mapToGlobal(QPoint(0, 0)).y()
                                    if parent is not None and parent.objectName() == "sourceGroup"
                                    else self.mapToGlobal(QPoint(0, 0)).y()
                                )
                                pos.setY(max(avail.top() + 8, top_y - popup_size.height() - 4))
                    container.resize(popup_size)
                    container.move(pos)

        def compact_label(self) -> str:
            idx = self.currentIndex()
            if 0 <= idx < self.count():
                val = self.itemData(idx, self.COMPACT_LABEL_ROLE)
                if val:
                    return str(val)
            return self.currentText().split("·", 1)[0].strip()

        def status_dot_color(self) -> str:
            idx = self.currentIndex()
            if 0 <= idx < self.count() and bool(self.itemData(idx, self.STATUS_WARN_ROLE)):
                return ui_theme.WARN
            return ui_theme.MINT

        def sizeHint(self):  # noqa: N802 (Qt casing)
            label = self.compact_label() or "Card"
            text_w = self.fontMetrics().horizontalAdvance(label)
            return QSize(max(6 + 7 + 7 + text_w + 6 + 12 + 6, 76), 26)

        def minimumSizeHint(self):  # noqa: N802 (Qt casing)
            return self.sizeHint()

        def paintEvent(self, event):  # noqa: N802 (Qt casing)
            painter = QPainter(self)
            painter.setRenderHint(QPainter.Antialiasing, True)
            painter.setRenderHint(QPainter.SmoothPixmapTransform, True)
            r = self.rect()

            popup_open = self.view() is not None and self.view().isVisible()
            if self.underMouse() or popup_open:
                painter.setPen(Qt.NoPen)
                painter.setBrush(QColor(ui_theme.SURFACE_HOVER))
                painter.drawRoundedRect(QRectF(r), 4.0, 4.0)

            if self.hasFocus():
                painter.setBrush(Qt.NoBrush)
                painter.setPen(QPen(QColor(ui_theme.ACCENT_SOFT), 2))
                painter.drawRoundedRect(QRectF(r).adjusted(1.0, 1.0, -1.0, -1.0), 4.0, 4.0)

            # 7px status dot
            dot_y = (r.height() - 7.0) / 2.0
            painter.setPen(Qt.NoPen)
            painter.setBrush(QColor(self.status_dot_color()))
            painter.drawEllipse(QRectF(6.0, dot_y, 7.0, 7.0))

            # Compact card model label
            painter.setFont(self.font())
            painter.setPen(QColor(ui_theme.TEXT))
            text_rect = QRectF(20.0, 0.0, max(0.0, r.width() - 20.0 - 24.0), float(r.height()))
            painter.drawText(text_rect, int(Qt.AlignVCenter | Qt.AlignLeft), self.compact_label())

            # Existing chevron-down.png (12x12)
            chev = self._chevron()
            if chev is not None and not chev.isNull():
                chev_x = r.width() - 6 - chev.width()
                chev_y = (r.height() - chev.height()) // 2
                painter.drawPixmap(chev_x, chev_y, chev)

else:
    _BreadcrumbCardCombo = None  # type: ignore[misc,assignment]


class UiStageMixin:
    """Header, video stage, telemetry deck, and Video & Audio tab builder."""

    def _build_ui_header_and_stage(self, ui_ctx: dict) -> None:
        self._cinema_fullscreen = False
        self.ui_mode = (
            "advanced" if str(self.saved_cfg.get("ui_mode", "simple")) == "advanced" else "simple"
        )
        self.resize(1440, 860)
        self.setMinimumSize(1180, 720)

        # Application & Window Icon
        icon_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "everlive.png")
        if os.path.isfile(icon_path):
            self.setWindowIcon(QIcon(icon_path))

        # Palette, spacing and control styling live in ui_theme.py so
        # the shell, inspector and dialogs share one source of truth.
        ui_theme.ensure_fonts()
        self.setStyleSheet(ui_theme.build_stylesheet())

        central_widget = QWidget()
        self.setCentralWidget(central_widget)
        self.root_layout = QVBoxLayout(central_widget)
        # The header and bottom bar are full-bleed; only the workspace
        # content between them is inset.
        self.root_layout.setContentsMargins(0, 0, 0, 0)
        self.root_layout.setSpacing(0)

        # =============================================================
        # 1. Top Studio Header Bar
        #    Brand · capture source · state · actions · mode · links
        # =============================================================
        self.header_widget = QFrame()
        self.header_widget.setObjectName("headerBar")
        self.header_widget.setFixedHeight(ui_theme.HEADER_HEIGHT)
        top_bar = QHBoxLayout(self.header_widget)
        top_bar.setContentsMargins(16, 0, 16, 0)
        top_bar.setSpacing(8)
        self.top_bar = top_bar

        if os.path.isfile(icon_path):
            lbl_icon = QLabel()
            pix = QPixmap(icon_path).scaled(26, 26, Qt.KeepAspectRatio, Qt.SmoothTransformation)
            lbl_icon.setPixmap(pix)
            lbl_icon.setFixedSize(26, 26)
            top_bar.addWidget(lbl_icon, 0, Qt.AlignVCenter)

        lbl_logo = QLabel("EVERLIVE")
        lbl_logo.setObjectName("logoTitle")
        top_bar.addWidget(lbl_logo, 0, Qt.AlignVCenter)

        lbl_ver = QLabel(f"v{__version__}")
        lbl_ver.setObjectName("logoVersion")
        top_bar.addWidget(lbl_ver, 0, Qt.AlignVCenter)

        top_bar.addSpacing(12)

        # --- Capture source: card name and DUO input share one group ---
        card_detected = (
            getattr(self.streamer, "mode", "unknown") != "unknown"
            or bool(getattr(self.streamer, "hw_info", {}).get("pci"))
            or bool(getattr(self.streamer, "hw_info", {}).get("usb_port"))
        )
        if card_detected:
            self._card_full_label = MODEL_NAMES.get(self.model, self.card_profile.display_name)
            self._card_short_label = self.card_profile.short_label or self._card_full_label
        else:
            self._card_full_label = "NO CAPTURE CARD"
            self._card_short_label = "NO CAPTURE CARD"

        self.source_group = QFrame()
        self.source_group.setObjectName("sourceGroup")
        self.source_group.setFixedHeight(ui_theme.CONTROL_H)
        source_layout = QHBoxLayout(self.source_group)
        source_layout.setContentsMargins(6, 0, 4, 0)
        source_layout.setSpacing(6)

        self.lbl_card_title = QLabel(self._card_full_label)
        self.lbl_card_title.setObjectName("sourceName")
        self.lbl_card_title.setAlignment(Qt.AlignVCenter | Qt.AlignLeft)
        self.lbl_card_title.setFixedHeight(ui_theme.CONTROL_H)
        self.lbl_card_title.setToolTip("Status: Standby")
        if not card_detected:
            self.lbl_card_title.setStyleSheet(
                "color: #FF6B7A; font-size: 12.5px; font-weight: 800; letter-spacing: 0.6px;"
            )
        source_layout.addWidget(self.lbl_card_title, 0, Qt.AlignVCenter)

        # Card selector: shown for single or multiple supported cards.
        self._capture_cards = _ev("detect_capture_cards", detect_capture_cards)(include_usb=True)
        if len(self._capture_cards) >= 1:
            self.lbl_card_title.setVisible(False)
            current_pci = card_selection_id(self.streamer.hw_info)
            self.combo_card = _BreadcrumbCardCombo()
            for card in self._capture_cards:
                selection = card_selection_id(card)
                is_active = selection == current_pci
                item_text, _tip = format_card_switcher_item(
                    card, is_active=is_active, cards=self._capture_cards
                )
                self.combo_card.addItem(item_text, selection)
                idx = self.combo_card.count() - 1
                is_warn = (card.get("mode") == "unknown") or bool(
                    card.get("pci")
                    and str(card.get("driver") or "") != "vfio-pci"
                    and card.get("mode") != "uvc"
                )
                self.combo_card.set_item_meta(
                    idx,
                    card_profile.card_short_name(card.get("model")),
                    warn=is_warn,
                    primary_label=card_picker_label(card),
                    slot_tag=card_slot_tag(card, cards=self._capture_cards),
                    is_active=is_active,
                )
                if is_active:
                    self.combo_card.setCurrentIndex(idx)
            self.combo_card.setToolTip(
                "Capture card used by the Console Hub. Switching restarts "
                "the Hub on the selected card and remembers the choice."
            )
            self.combo_card.currentIndexChanged.connect(self.on_card_changed)
            source_layout.addWidget(self.combo_card, 0, Qt.AlignVCenter)

            self.btn_bind_card = QPushButton("Bind")
            self.btn_bind_card.setObjectName("sourceBindBtn")
            self.btn_bind_card.setFixedHeight(24)
            self.btn_bind_card.setCursor(Qt.PointingHandCursor)
            self.btn_bind_card.setAccessibleName("Bind Capture Card to VFIO")
            self.btn_bind_card.setToolTip("Bind the detected PCIe capture card to vfio-pci.")
            self.btn_bind_card.clicked.connect(self._bind_selected_card)
            self.btn_bind_card.setVisible(False)
            source_layout.addWidget(self.btn_bind_card, 0, Qt.AlignVCenter)

            if len(self._capture_cards) > 1:
                # Multiview: every other card in its own tile on the stage.
                self.btn_multiview = IconButton(
                    "table-cells-large",
                    "Multiview: show the other capture cards beside this one. "
                    "Record then records every card.",
                    checkable=True,
                    size=24,
                    icon_size=13,
                )
                self.btn_multiview.setChecked(
                    bool(_ev("load_settings", load_settings)().get("multiview", False))
                )
                self.btn_multiview.toggled.connect(self.on_multiview_toggled)
                source_layout.addWidget(self.btn_multiview, 0, Qt.AlignVCenter)

        self.lbl_bus_badge = QLabel("USB")
        self.lbl_bus_badge.setObjectName("sourceBusBadge")
        self.lbl_bus_badge.setAlignment(Qt.AlignCenter)
        self.lbl_bus_badge.setFixedHeight(22)
        self.lbl_bus_badge.setVisible(
            card_detected and getattr(self.card_profile, "bus", "pci") == "usb"
        )
        source_layout.addWidget(self.lbl_bus_badge, 0, Qt.AlignVCenter)

        self.lbl_source_slash = QLabel("/")
        self.lbl_source_slash.setObjectName("sourceSlash")
        self.lbl_source_slash.setAlignment(Qt.AlignCenter)
        self.lbl_source_slash.setVisible(False)
        source_layout.addWidget(self.lbl_source_slash, 0, Qt.AlignVCenter)

        # Built for every card; _apply_card_profile() shows it on the DUO.
        saved_input = _ev("load_settings", load_settings)().get("duo_input", 0)
        self.combo_duo_input = SegmentedControl(
            [("HDMI 1", 0), ("HDMI 2", 1)],
            button_height=24,
            object_name="sourceBreadcrumbSegment",
            equal_widths=False,
        )
        self.combo_duo_input.setFixedHeight(28)
        self.combo_duo_input._layout.setContentsMargins(2, 2, 2, 2)
        self.combo_duo_input._layout.setSpacing(2)
        self.combo_duo_input.setCurrentIndex(1 if saved_input == 1 else 0)
        self.combo_duo_input.setToolTip(
            "Select which Live Gamer DUO HDMI input is shown in the "
            "gaming window and primary capture stream."
        )
        self.combo_duo_input.currentIndexChanged.connect(self.on_duo_input_changed)
        source_layout.addWidget(self.combo_duo_input, 0, Qt.AlignVCenter)

        top_bar.addWidget(self.source_group, 0, Qt.AlignVCenter)

        top_bar.addStretch(1)

        # Hidden compatibility carrier; existing update paths still write
        # the compact status text here and to the card-chip tooltip.
        self.lbl_pill = QLabel("○ Standby", self.header_widget)
        self.lbl_pill.setVisible(False)

        # Fused primary capture controls.
        self.action_group = QWidget()
        self.action_group.setObjectName("actionGroup")
        self.action_group.setAttribute(Qt.WA_StyledBackground, True)
        self.action_group.setFixedHeight(ui_theme.CONTROL_H)
        action_layout = QHBoxLayout(self.action_group)
        action_layout.setContentsMargins(1, 1, 1, 1)
        action_layout.setSpacing(0)

        btn_h = ui_theme.CONTROL_H - 2
        self.btn_launch = IconButton(
            "play",
            "Start Gaming",
            size=btn_h,
            icon_size=16,
            color="#FFFFFF",
            active_color="#FFFFFF",
        )
        self.btn_launch.setObjectName("actionStart")
        self.btn_launch.clicked.connect(self.toggle_stream)
        action_layout.addWidget(self.btn_launch)

        self.btn_studio = IconButton(
            "tower-broadcast",
            "Start Studio / Headless (OBS)",
            size=btn_h,
            icon_size=16,
        )
        self.btn_studio.setObjectName("actionButton")
        preload_lib = self.card_profile.preload_library or "userspace SHM"
        self.btn_studio.setToolTip(
            "Runs the userspace engine headless and publishes native video & audio "
            f"to PipeWire, Userspace SHM ({preload_lib}), and optional V4L2 for OBS/Discord."
        )
        self.btn_studio.clicked.connect(self.toggle_studio)
        if not self.vfio_mode:
            self.btn_studio.setEnabled(False)
            self.btn_studio.setToolTip("Studio / headless mode requires the userspace VFIO engine.")
        action_layout.addWidget(self.btn_studio)

        # Picture-in-picture overlay over the main card's picture.
        self.btn_pip = IconButton(
            "window-restore",
            "Picture-in-picture overlay: shows a webcam or 2nd capture source in a corner "
            "of the picture and adds it to recordings. Settings: Capture "
            "→ Picture-in-Picture.",
            checkable=True,
            size=btn_h,
            icon_size=15,
        )
        self.btn_pip.setObjectName("actionButton")
        self.btn_pip.setChecked(
            bool(everlive_cam.normalize_settings(load_settings())["pip_enabled"])
        )
        self.btn_pip.toggled.connect(self.on_pip_toggled)
        action_layout.addWidget(self.btn_pip)

        self.btn_record = IconButton(
            "record",
            "Start Video Recording (Ctrl+R)",
            size=btn_h,
            icon_size=15,
            color=ui_theme.DANGER,
            active_color=ui_theme.ON_ACCENT,
        )
        self.btn_record.setObjectName("actionRecord")
        self.btn_record.setProperty("recording", False)
        self.btn_record.clicked.connect(self.toggle_recording)
        action_layout.addWidget(self.btn_record)

        self.btn_resync = IconButton(
            "rotate",
            "Restart the userspace VFIO engine. HDMI hot-switching is automatic."
            if self.vfio_mode
            else "Trigger hardware HDMI handshake (HPD pulse) - also key 'H' in window",
            size=btn_h,
            icon_size=16,
        )
        self.btn_resync.setObjectName("actionButton")
        self.btn_resync.clicked.connect(self.force_resync)
        action_layout.addWidget(self.btn_resync)

        top_bar.addWidget(self.action_group, 0, Qt.AlignVCenter)
        self._update_action_group_positions()

        top_bar.addSpacing(6)

        self.combo_ui_mode = QComboBox()
        self.combo_ui_mode.setObjectName("headerModeCombo")
        self.combo_ui_mode.addItem("Simple", "simple")
        self.combo_ui_mode.addItem("Advanced", "advanced")
        saved_mode = (
            "advanced" if str(self.saved_cfg.get("ui_mode", "simple")) == "advanced" else "simple"
        )
        self.combo_ui_mode.setCurrentIndex(self.combo_ui_mode.findData(saved_mode))
        self.combo_ui_mode.setFixedHeight(ui_theme.CONTROL_H)
        self.combo_ui_mode.setMinimumWidth(124)
        self.combo_ui_mode.setToolTip(
            "Simple hides the inspector and telemetry deck. Advanced "
            "exposes the full control surface."
        )
        self.combo_ui_mode.currentIndexChanged.connect(self.on_ui_mode_changed)
        top_bar.addWidget(self.combo_ui_mode, 0, Qt.AlignVCenter)

        top_bar.addSpacing(4)

        self.btn_discord = IconButton(
            "discord",
            "Join the EverLive Discord community",
            size=ui_theme.CONTROL_H,
            icon_size=18,
            resting_opacity=0.55,
        )
        self.btn_discord.clicked.connect(
            lambda: QDesktopServices.openUrl(QUrl("https://discord.com/invite/D2XFhkPMmc"))
        )
        top_bar.addWidget(self.btn_discord, 0, Qt.AlignVCenter)

        self.btn_github = IconButton(
            "github",
            "EverLive on GitHub",
            size=ui_theme.CONTROL_H,
            icon_size=18,
            resting_opacity=0.55,
        )
        self.btn_github.clicked.connect(
            lambda: QDesktopServices.openUrl(QUrl("https://github.com/everlite/everlive"))
        )
        top_bar.addWidget(self.btn_github, 0, Qt.AlignVCenter)

        self.btn_help = IconButton(
            "help",
            "Help and keyboard shortcuts",
            size=ui_theme.CONTROL_H,
            icon_size=18,
            resting_opacity=0.55,
        )
        self.btn_help.clicked.connect(self.on_help_clicked)
        top_bar.addWidget(self.btn_help, 0, Qt.AlignVCenter)

        self.root_layout.addWidget(self.header_widget)

        self.content_widget = QWidget()
        self.content_layout = QVBoxLayout(self.content_widget)
        self.content_layout.setContentsMargins(14, 10, 14, 10)
        self.content_layout.setSpacing(10)
        self.root_layout.addWidget(self.content_widget, 1)

        # =============================================================
        # 2. Main Workspace Split: Left Monitor Stage + Right Inspector
        # =============================================================
        self.workspace_widget = QWidget()
        workspace_layout = QHBoxLayout(self.workspace_widget)
        workspace_layout.setContentsMargins(0, 0, 0, 0)
        workspace_layout.setSpacing(10)

        # -------------------------------------------------------------
        # 2A. Left/Center Column: Unified Video+Transport Card + 3 Veyra Meters
        # -------------------------------------------------------------
        self.center_stage_widget = QWidget()
        stage_col = QVBoxLayout(self.center_stage_widget)
        stage_col.setContentsMargins(0, 0, 0, 0)
        stage_col.setSpacing(10)

        # --- Unified Video + Transport Card (Veyra vwrap style) ---
        self.video_stage_frame = QFrame()
        self.video_stage_frame.setObjectName("videoStageFrame")
        self.video_stage_frame.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Expanding)
        stage_frame_layout = QVBoxLayout(self.video_stage_frame)
        stage_frame_layout.setContentsMargins(1, 1, 1, 1)
        stage_frame_layout.setSpacing(0)

        # Grid for the multiview stage: the main video host sits at
        # (0, 0); extra cards' tiles are added beside it when Multiview
        # is on.
        self.stage_grid_host = QWidget(self.video_stage_frame)
        self.stage_grid = QGridLayout(self.stage_grid_host)
        self.stage_grid.setContentsMargins(0, 0, 0, 0)
        self.stage_grid.setSpacing(0)

        self.primary_tile_frame = QFrame(self.stage_grid_host)
        self.primary_tile_frame.setObjectName("primaryTileFrame")
        self.primary_tile_frame.setStyleSheet(
            "QFrame#primaryTileFrame { background: transparent; border: none; }"
        )
        primary_tile_lay = QVBoxLayout(self.primary_tile_frame)
        primary_tile_lay.setContentsMargins(0, 0, 0, 0)
        primary_tile_lay.setSpacing(0)

        self.primary_tile_bar = QWidget(self.primary_tile_frame)
        self.primary_tile_bar.setFixedHeight(32)
        self.primary_tile_bar.setStyleSheet(
            f"background-color: {ui_theme.SURFACE}; border-bottom: 1px solid {ui_theme.BORDER};"
        )
        primary_bar_lay = QHBoxLayout(self.primary_tile_bar)
        primary_bar_lay.setContentsMargins(10, 0, 10, 0)
        primary_bar_lay.setSpacing(8)

        self.lbl_primary_badge = QLabel("PRIMARY", self.primary_tile_bar)
        self.lbl_primary_badge.setStyleSheet(
            "background-color: #25334A;"
            f" color: {ui_theme.BLUE_TEXT};"
            " border-radius: 4px; padding: 1px 6px;"
            " font-size: 10px; font-weight: 700; letter-spacing: 0.5px;"
        )
        self.lbl_primary_badge.setToolTip(
            "Active Hub card — Inspector and bottom-bar controls affect this card"
        )
        primary_bar_lay.addWidget(self.lbl_primary_badge)

        self.lbl_primary_tile_name = QLabel(
            card_display_name(self.streamer.hw_info), self.primary_tile_bar
        )
        self.lbl_primary_tile_name.setStyleSheet(
            f"color: {ui_theme.TEXT}; font-size: 11.5px; font-weight: 700;"
            " letter-spacing: 0.4px; border: none;"
        )
        primary_bar_lay.addWidget(self.lbl_primary_tile_name)

        self.lbl_primary_tile_input = QLabel("HDMI · Standby", self.primary_tile_bar)
        self.lbl_primary_tile_input.setStyleSheet(
            f"color: {ui_theme.TEXT_MUTED}; font-size: 11px; border: none;"
        )
        primary_bar_lay.addWidget(self.lbl_primary_tile_input, 1)

        self.lbl_primary_tile_audio = QLabel("No Audio", self.primary_tile_bar)
        self.lbl_primary_tile_audio.setStyleSheet(
            f"color: {ui_theme.TEXT_MUTED}; font-size: 11px; font-weight: 600; border: none;"
        )
        primary_bar_lay.addWidget(self.lbl_primary_tile_audio)

        self.lbl_primary_tile_rec = QLabel("", self.primary_tile_bar)
        self.lbl_primary_tile_rec.setStyleSheet(
            f"color: {ui_theme.DANGER}; font-size: 11px; font-weight: 700; border: none;"
        )
        self.lbl_primary_tile_rec.setVisible(False)
        primary_bar_lay.addWidget(self.lbl_primary_tile_rec)

        self.primary_tile_bar.setVisible(False)
        primary_tile_lay.addWidget(self.primary_tile_bar)

        self.lbl_primary_tile_error = QLabel("", self.primary_tile_frame)
        self.lbl_primary_tile_error.setWordWrap(True)
        self.lbl_primary_tile_error.setStyleSheet(
            f"background-color: {ui_theme.DANGER_BG};"
            f" color: {ui_theme.DANGER};"
            f" border-bottom: 1px solid {ui_theme.DANGER_BORDER};"
            " padding: 4px 10px; font-size: 11px; font-weight: 600;"
        )
        self.lbl_primary_tile_error.setVisible(False)
        primary_tile_lay.addWidget(self.lbl_primary_tile_error)

        self.video_host = QWidget(self.primary_tile_frame)
        self.video_host.setAccessibleName("Capture Video Stage")
        self.video_host.setAccessibleDescription("Live hardware capture video preview surface")
        self.video_host.setFocusPolicy(Qt.StrongFocus)
        self.video_host.setAttribute(Qt.WA_NativeWindow, True)
        self.video_host.setAttribute(Qt.WA_DontCreateNativeAncestors, True)
        self.video_host.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Expanding)
        self.video_host.setStyleSheet(f"background-color: {ui_theme.VIDEO_BG};")
        self.video_host.installEventFilter(self)

        # Rounded-corner mask for the native video surface.  The engine's
        # SDL window and its native host are rectangular, so this raised
        # sibling covers the corner cut-outs instead of relying on the
        # frame's QSS radius to clip a child window.
        self.video_corner_overlay = QWidget(self.primary_tile_frame)
        self.video_corner_overlay.setObjectName("videoCornerOverlay")
        self.video_corner_overlay.setAttribute(Qt.WA_NativeWindow, True)
        self.video_corner_overlay.setAttribute(Qt.WA_DontCreateNativeAncestors, True)
        self.video_corner_overlay.setAttribute(Qt.WA_TransparentForMouseEvents, True)
        self.video_corner_overlay.setStyleSheet(f"background-color: {ui_theme.SURFACE};")
        self.video_corner_overlay.hide()

        # Webcam preview: a native sibling raised above video_host (and
        # the engine window inside it).
        self.pip_host = PipPreview(self.primary_tile_frame)
        # The preview is display-only; never let it steal OSD clicks.
        self.pip_host.setAttribute(Qt.WA_TransparentForMouseEvents, True)
        self.pip_host.hide()

        host_inner_layout = QVBoxLayout(self.video_host)
        host_inner_layout.setContentsMargins(24, 24, 24, 24)
        host_inner_layout.setSpacing(0)

        # Standby / Status Overlay inside the video stage (hidden when embedded SDL is active)
        self.video_standby_overlay = NoSignalCanvas(self.video_host)
        host_inner_layout.addWidget(self.video_standby_overlay)

        # Detached remote-session card, overlaid on the stage.
        self.remote_card = QFrame(self.video_host)
        self.remote_card.setObjectName("remoteCard")
        self.remote_card.setFixedSize(440, 196)
        self.remote_card.setVisible(False)
        remote_lay = QVBoxLayout(self.remote_card)
        remote_lay.setContentsMargins(24, 22, 24, 20)
        remote_lay.setSpacing(10)
        remote_title = QLabel("REMOTE SESSION ATTACHED")
        remote_title.setObjectName("remoteTitle")
        remote_title.setAlignment(Qt.AlignCenter)
        remote_lay.addWidget(remote_title)
        remote_sub = QLabel("Click below or press 'T' to dock video here.")
        remote_sub.setObjectName("hintText")
        remote_sub.setWordWrap(True)
        remote_sub.setAlignment(Qt.AlignCenter)
        remote_lay.addWidget(remote_sub)
        remote_lay.addStretch(1)
        self.btn_remote_takeback = QPushButton("Take Back Capture")
        self.btn_remote_takeback.setObjectName("btnLaunchStart")
        self.btn_remote_takeback.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_remote_takeback.setCursor(Qt.PointingHandCursor)
        self.btn_remote_takeback.clicked.connect(self._remote_dock)
        remote_lay.addWidget(self.btn_remote_takeback)

        primary_tile_lay.addWidget(self.video_host, 1)
        self.stage_grid.addWidget(self.primary_tile_frame, 0, 0)
        stage_frame_layout.addWidget(self.stage_grid_host, 1)

        # Force creation of the native X11 window handle early
        _ = self.video_host.winId()

        # The audio transport moved into the full-width bottom bar, so the
        # video card is now a clean, uninterrupted stage.
        self.onboarding_banner = QFrame()
        self.onboarding_banner.setObjectName("onboardingBanner")
        ob_lay = QHBoxLayout(self.onboarding_banner)
        ob_lay.setContentsMargins(16, 12, 16, 12)
        ob_lay.setSpacing(16)
        ob_text = QVBoxLayout()
        ob_text.setContentsMargins(0, 0, 0, 0)
        ob_text.setSpacing(4)

        ob_head = QHBoxLayout()
        ob_head.setContentsMargins(0, 0, 0, 0)
        ob_head.setSpacing(8)
        self.lbl_onboarding_badge = StatusChip("First-Run", "accent", height=22)
        ob_head.addWidget(self.lbl_onboarding_badge, 0, Qt.AlignVCenter)
        self.lbl_onboarding_title = QLabel("First-Run Setup")
        self.lbl_onboarding_title.setObjectName("onboardingTitle")
        ob_head.addWidget(self.lbl_onboarding_title, 0, Qt.AlignVCenter)
        ob_head.addStretch(1)
        ob_text.addLayout(ob_head)

        self.lbl_onboarding_summary = QLabel("")
        self.lbl_onboarding_summary.setObjectName("onboardingSummary")
        self.lbl_onboarding_summary.setWordWrap(True)
        ob_text.addWidget(self.lbl_onboarding_summary)

        self.lbl_onboarding_steps = QLabel("")
        self.lbl_onboarding_steps.setObjectName("onboardingSteps")
        self.lbl_onboarding_steps.setWordWrap(True)
        ob_text.addWidget(self.lbl_onboarding_steps)
        ob_lay.addLayout(ob_text, 1)

        ob_actions = QHBoxLayout()
        ob_actions.setContentsMargins(0, 0, 0, 0)
        ob_actions.setSpacing(8)
        self.btn_onboarding_action = QPushButton("Setup Wizard")
        self.btn_onboarding_action.setObjectName("btnPrimary")
        self.btn_onboarding_action.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_onboarding_action.setCursor(Qt.PointingHandCursor)
        self.btn_onboarding_action.setToolTip("Open the guided First-Run Setup Wizard.")
        self.btn_onboarding_action.clicked.connect(self._on_onboarding_banner_action)
        ob_actions.addWidget(self.btn_onboarding_action)

        self.btn_onboarding_checklist = QPushButton("Checklist")
        self.btn_onboarding_checklist.setObjectName("btnGhost")
        self.btn_onboarding_checklist.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_onboarding_checklist.setCursor(Qt.PointingHandCursor)
        self.btn_onboarding_checklist.setToolTip("Open the 6-step First-Run Checklist.")
        self.btn_onboarding_checklist.clicked.connect(self._open_onboarding_dialog)
        self.btn_onboarding_checklist.setVisible(False)
        ob_actions.addWidget(self.btn_onboarding_checklist)

        self.btn_onboarding_doctor = QPushButton("Run Diagnostics")
        self.btn_onboarding_doctor.setObjectName("btnGhost")
        self.btn_onboarding_doctor.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_onboarding_doctor.setCursor(Qt.PointingHandCursor)
        self.btn_onboarding_doctor.setToolTip(
            "Run everlive-ctl doctor to inspect hardware, permissions, and paths."
        )
        self.btn_onboarding_doctor.clicked.connect(self._run_doctor_diagnostics)
        ob_actions.addWidget(self.btn_onboarding_doctor)

        self.btn_onboarding_dismiss = QPushButton("Dismiss")
        self.btn_onboarding_dismiss.setObjectName("btnGhost")
        self.btn_onboarding_dismiss.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_onboarding_dismiss.setCursor(Qt.PointingHandCursor)
        self.btn_onboarding_dismiss.setToolTip(
            "Hide this banner when no critical setup steps remain."
        )
        self.btn_onboarding_dismiss.clicked.connect(self._dismiss_onboarding_banner)
        ob_actions.addWidget(self.btn_onboarding_dismiss)
        ob_lay.addLayout(ob_actions, 0)
        ob_lay.setAlignment(ob_actions, Qt.AlignVCenter)

        self._sync_onboarding_banner_buttons()
        self.onboarding_banner.setVisible(False)
        stage_col.addWidget(self.onboarding_banner, 0)

        # Inline error recovery & expandable log panel (replaces "see streamer.log")
        self.error_panel = QFrame()
        self.error_panel.setObjectName("errorRecoveryPanel")
        err_lay = QVBoxLayout(self.error_panel)
        err_lay.setContentsMargins(16, 12, 16, 12)
        err_lay.setSpacing(8)

        err_head = QHBoxLayout()
        err_head.setContentsMargins(0, 0, 0, 0)
        err_head.setSpacing(8)
        self.lbl_error_badge = StatusChip("Error", "danger", height=22)
        err_head.addWidget(self.lbl_error_badge, 0, Qt.AlignVCenter)
        self.lbl_error_title = QLabel("Capture Error")
        self.lbl_error_title.setObjectName("errorPanelTitle")
        err_head.addWidget(self.lbl_error_title, 0, Qt.AlignVCenter)
        err_head.addStretch(1)
        err_lay.addLayout(err_head)

        self.lbl_error_summary = QLabel("")
        self.lbl_error_summary.setObjectName("errorPanelSummary")
        self.lbl_error_summary.setWordWrap(True)
        err_lay.addWidget(self.lbl_error_summary)

        self.lbl_error_fix_note = QLabel("")
        self.lbl_error_fix_note.setObjectName("hintText")
        self.lbl_error_fix_note.setWordWrap(True)
        self.lbl_error_fix_note.setVisible(False)
        err_lay.addWidget(self.lbl_error_fix_note)

        self.error_cmd_row = QWidget(self.error_panel)
        cmd_lay = QHBoxLayout(self.error_cmd_row)
        cmd_lay.setContentsMargins(0, 0, 0, 0)
        cmd_lay.setSpacing(8)
        self.lbl_error_fix_cmd = QLabel("")
        self.lbl_error_fix_cmd.setObjectName("onboardingCommand")
        self.lbl_error_fix_cmd.setWordWrap(True)
        self.lbl_error_fix_cmd.setTextInteractionFlags(Qt.TextSelectableByMouse)
        cmd_lay.addWidget(self.lbl_error_fix_cmd, 1)
        self.btn_error_copy_fix = QPushButton("Copy Command")
        self.btn_error_copy_fix.setObjectName("btnGhost")
        self.btn_error_copy_fix.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_error_copy_fix.setCursor(Qt.PointingHandCursor)
        self.btn_error_copy_fix.clicked.connect(self._copy_error_fix_command)
        cmd_lay.addWidget(self.btn_error_copy_fix, 0)
        self.error_cmd_row.setVisible(False)
        err_lay.addWidget(self.error_cmd_row)

        err_actions = QHBoxLayout()
        err_actions.setContentsMargins(0, 0, 0, 0)
        err_actions.setSpacing(8)
        self.btn_error_primary = QPushButton("Retry")
        self.btn_error_primary.setObjectName("btnPrimary")
        self.btn_error_primary.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_error_primary.setCursor(Qt.PointingHandCursor)
        self.btn_error_primary.clicked.connect(self._on_error_panel_primary_action)
        err_actions.addWidget(self.btn_error_primary)

        self.btn_error_toggle_log = QPushButton("Show Log (20 lines)")
        self.btn_error_toggle_log.setObjectName("btnGhost")
        self.btn_error_toggle_log.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_error_toggle_log.setCheckable(True)
        self.btn_error_toggle_log.setCursor(Qt.PointingHandCursor)
        self.btn_error_toggle_log.toggled.connect(self._on_error_log_toggled)
        err_actions.addWidget(self.btn_error_toggle_log)

        self.btn_error_doctor = QPushButton("Run Diagnostics")
        self.btn_error_doctor.setObjectName("btnGhost")
        self.btn_error_doctor.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_error_doctor.setCursor(Qt.PointingHandCursor)
        self.btn_error_doctor.clicked.connect(self._run_doctor_diagnostics)
        err_actions.addWidget(self.btn_error_doctor)

        self.btn_error_copy_diag = QPushButton("Copy Diagnostics")
        self.btn_error_copy_diag.setObjectName("btnGhost")
        self.btn_error_copy_diag.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_error_copy_diag.setCursor(Qt.PointingHandCursor)
        self.btn_error_copy_diag.setToolTip(
            "Copy everlive-ctl doctor output, versions, paths, and recent log lines."
        )
        self.btn_error_copy_diag.clicked.connect(self._copy_full_diagnostics)
        err_actions.addWidget(self.btn_error_copy_diag)

        err_actions.addStretch(1)
        self.btn_error_dismiss = QPushButton("Dismiss")
        self.btn_error_dismiss.setObjectName("btnGhost")
        self.btn_error_dismiss.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_error_dismiss.setCursor(Qt.PointingHandCursor)
        self.btn_error_dismiss.clicked.connect(self._clear_error_panel)
        err_actions.addWidget(self.btn_error_dismiss)
        err_lay.addLayout(err_actions)

        self.error_log_view = QTextEdit(self.error_panel)
        self.error_log_view.setObjectName("errorLogView")
        self.error_log_view.setReadOnly(True)
        self.error_log_view.setFixedHeight(170)
        self.error_log_view.setVisible(False)
        err_lay.addWidget(self.error_log_view)

        self.error_panel.setVisible(False)
        stage_col.addWidget(self.error_panel, 0)

        stage_col.addWidget(self.video_stage_frame, 1)

        ui_ctx["workspace_layout"] = workspace_layout
        ui_ctx["stage_col"] = stage_col

    def _build_ui_telemetry_and_video(self, ui_ctx: dict) -> None:
        workspace_layout = ui_ctx["workspace_layout"]
        stage_col = ui_ctx["stage_col"]
        # =============================================================
        # 2A-Bottom. Compact Unified EverLive Telemetry Strip
        # =============================================================
        self.telemetry_strip = QFrame()
        self.telemetry_strip.setObjectName("telemetryDeck")
        self.telemetry_strip.setFixedHeight(140)
        deck_layout = QVBoxLayout(self.telemetry_strip)
        deck_layout.setContentsMargins(16, 12, 16, 12)
        deck_layout.setSpacing(6)
        deck_title = QLabel("TELEMETRY DECK")
        deck_title.setObjectName("sectionTitle")
        deck_layout.addWidget(deck_title)
        tele_row = QHBoxLayout()
        tele_row.setContentsMargins(0, 0, 0, 0)
        tele_row.setSpacing(16)

        def _vsep():
            v = QFrame()
            v.setFixedWidth(1)
            v.setStyleSheet("background-color: #2A2D3E;")
            return v

        # --- Status ---------------------------------------------------
        seg1 = QVBoxLayout()
        seg1.setContentsMargins(0, 0, 0, 0)
        seg1.setSpacing(4)

        s1_title = QLabel("STATUS")
        s1_title.setObjectName("sectionTitle")
        seg1.addWidget(s1_title)

        s1_top = QHBoxLayout()
        s1_top.setContentsMargins(0, 0, 0, 0)
        s1_top.setSpacing(8)
        self.lbl_sig_tag = QLabel("● STANDBY")
        self.lbl_sig_tag.setStyleSheet(
            "color: #9AA0B0; background: transparent; border: none; "
            "padding: 0px; font-size: 11px; font-weight: 700;"
        )
        s1_top.addWidget(self.lbl_sig_tag, 0, Qt.AlignVCenter)
        self.lbl_hero_signal = ElidingLabel("· No HDMI Signal")
        self.lbl_hero_signal.setObjectName("heroSignal")
        s1_top.addWidget(self.lbl_hero_signal, 1)
        seg1.addLayout(s1_top)

        # Granular status sub-column: format/tonemap, EDID and route.
        s1_sub = QGridLayout()
        s1_sub.setContentsMargins(0, 0, 0, 0)
        s1_sub.setHorizontalSpacing(16)
        s1_sub.setVerticalSpacing(2)
        self.lbl_kv_color = QLabel("YUV 4:2:2 · SDR")
        self.lbl_kv_color.setObjectName("kvKey")
        self.lbl_kv_pclk = QLabel(f"EDID: {self._edid_profile_label()}")
        self.lbl_kv_pclk.setObjectName("kvKey")
        self.lbl_kv_route = QLabel(f"SHM ({self._preload_node()})")
        self.lbl_kv_route.setObjectName("kvKey")
        s1_sub.addWidget(self.lbl_kv_color, 0, 0)
        s1_sub.addWidget(self.lbl_kv_pclk, 0, 1)
        s1_sub.addWidget(self.lbl_kv_route, 1, 0, 1, 2)
        seg1.addLayout(s1_sub)

        self.lbl_hero_meta = QLabel("", self.telemetry_strip)
        self.lbl_hero_meta.setObjectName("heroMeta")
        self.lbl_hero_meta.setVisible(False)
        self.lbl_kv_audio = QLabel("No HDMI Audio", self.telemetry_strip)
        self.lbl_kv_audio.setObjectName("kvKey")
        self.lbl_kv_audio.setVisible(False)

        # Retained for the status-update path; not shown in the deck.
        self.status_light = VeyraStatusLight(self.telemetry_strip)
        self.status_light.setVisible(False)
        tele_row.addLayout(seg1, 10)
        tele_row.addWidget(_vsep())

        # --- Frame rate and cadence ----------------------------------
        seg2 = QVBoxLayout()
        seg2.setContentsMargins(0, 0, 0, 0)
        seg2.setSpacing(4)

        fps_row = QHBoxLayout()
        fps_row.setContentsMargins(0, 0, 0, 0)
        fps_row.setSpacing(6)
        self.lbl_fps_hero = QLabel("0.0")
        self.lbl_fps_hero.setObjectName("fpsHero")
        fps_row.addWidget(self.lbl_fps_hero, 0, Qt.AlignBaseline)
        self.lbl_fps_unit = QLabel("fps")
        self.lbl_fps_unit.setObjectName("fpsUnit")
        fps_row.addWidget(self.lbl_fps_unit, 0, Qt.AlignBaseline)
        self.lbl_drops_counter = QLabel("0 drops · 0 underrun")
        self.lbl_drops_counter.setStyleSheet(
            f"color: #ACA5C0; font-family: {ui_theme.MONO_STACK}; font-size: 13px;"
        )
        fps_row.addWidget(self.lbl_drops_counter, 1, Qt.AlignRight | Qt.AlignBaseline)
        seg2.addLayout(fps_row)

        self.fps_sparkline = VeyraSparkline()
        seg2.addWidget(self.fps_sparkline)
        tele_row.addLayout(seg2, 12)
        tele_row.addWidget(_vsep())

        # --- Pipeline bars (mockup: PCIe DMA + Latency) --------------
        seg3 = QVBoxLayout()
        seg3.setContentsMargins(0, 0, 0, 0)
        seg3.setSpacing(5)
        self.bar_dma = VeyraMetricBar(
            "USB Link" if self.uvc_mode else "PCIe DMA", "#38BDF8", "#BB96F3"
        )
        self.bar_latency = VeyraMetricBar(
            "GPU Render" if self.uvc_mode else "Latency", "#5ED4B2", "#38BDF8"
        )
        self.bar_vram = VeyraMetricBar("VRAM", "#BB96F3", "#F287A7", self.telemetry_strip)
        self.bar_vram.setVisible(False)
        self.bar_cpu = VeyraMetricBar("CPU", "#F0B17B", "#EF6FA3", self.telemetry_strip)
        self.bar_cpu.setVisible(False)
        seg3.addWidget(self.bar_dma)
        seg3.addWidget(self.bar_latency)

        self.lbl_budget_note = QLabel("Budget 16.7 ms / frame")
        self.lbl_budget_note.setStyleSheet(
            f"color: #94A3B8; font-family: {ui_theme.MONO_STACK}; font-size: 13px;"
        )
        seg3.addWidget(self.lbl_budget_note)

        self.lbl_fg_status = QLabel("VRAM: — / — GB")
        self.lbl_fg_status.setObjectName("telemetryMeta")
        seg3.addWidget(self.lbl_fg_status)

        self.lbl_tele_pipeline = QLabel("— ms Latency · 0.0 FPS", self.telemetry_strip)
        self.lbl_tele_pipeline.setVisible(False)
        self.lbl_tele_routing = QLabel(
            "DMA: 0 MB/s · Drops: 0 · Underruns: 0", self.telemetry_strip
        )
        self.lbl_tele_routing.setVisible(False)
        tele_row.addLayout(seg3, 9)
        tele_row.addWidget(_vsep())

        # --- DMA / GPU / CPU orbs ------------------------------------
        orbs_row = QHBoxLayout()
        orbs_row.setContentsMargins(0, 0, 0, 0)
        orbs_row.setSpacing(8)
        self.orb_budget = VeyraPerfOrb("SOURCE" if self.uvc_mode else "DMA", size=52)
        self.orb_gpu = VeyraPerfOrb("GPU", size=52)
        self.orb_cpu = VeyraPerfOrb("CPU", size=52)
        orbs_row.addWidget(self.orb_budget)
        orbs_row.addWidget(self.orb_gpu)
        orbs_row.addWidget(self.orb_cpu)
        tele_row.addLayout(orbs_row, 0)

        self.lbl_tele_cadence = QLabel("CPU: —% · GPU: —%", self.telemetry_strip)
        self.lbl_tele_cadence.setVisible(False)
        deck_layout.addLayout(tele_row)
        stage_col.addWidget(self.telemetry_strip, 0)
        workspace_layout.addWidget(self.center_stage_widget, 1)

        # -------------------------------------------------------------
        # 2B. Right Inspector Sidebar: Tabbed EverLive Studio Controls
        # -------------------------------------------------------------
        self.right_dock = QWidget()
        self.right_dock.setFixedWidth(ui_theme.INSPECTOR_WIDTH)
        dock_layout = QVBoxLayout(self.right_dock)
        dock_layout.setContentsMargins(0, 0, 0, 0)
        dock_layout.setSpacing(12)

        def _section(
            title: str, dot_color: str = "#F287A7", right_widget: Optional[QWidget] = None
        ):
            frame = QFrame()
            frame.setObjectName("cardFrame")
            lay = QVBoxLayout(frame)
            lay.setContentsMargins(12, 12, 12, 12)
            lay.setSpacing(10)
            h_head = QHBoxLayout()
            h_head.setContentsMargins(0, 0, 0, 0)
            h_head.setSpacing(6)
            head = QLabel(title)
            head.setObjectName("sectionTitle")
            h_head.addWidget(head, 0, Qt.AlignVCenter)
            h_head.addStretch(1)
            if right_widget is not None:
                h_head.addWidget(right_widget, 0, Qt.AlignVCenter)
            lay.addLayout(h_head)
            grid = QGridLayout()
            grid.setHorizontalSpacing(10)
            grid.setVerticalSpacing(12)
            lay.addLayout(grid)
            return frame, grid

        def _field(text, tip=""):
            lbl = QLabel(text)
            lbl.setObjectName("fieldLabel")
            if tip:
                lbl.setToolTip(tip)
            return lbl

        def _hint(text):
            lbl = QLabel(text)
            lbl.setObjectName("hintText")
            lbl.setWordWrap(True)
            return lbl

        def _stacked_field(text, control, tip=""):
            """Label above its input, per the mockup form layout."""
            box = QWidget()
            lay = QVBoxLayout(box)
            lay.setContentsMargins(0, 0, 0, 0)
            lay.setSpacing(8)
            lay.addWidget(_field(text, tip))
            lay.addWidget(control)
            return box

        def _shrinkable(combo):
            """Let a combo follow the inspector width instead of its
            longest item, which otherwise overflows the card."""
            combo.setSizeAdjustPolicy(QComboBox.AdjustToMinimumContentsLengthWithIcon)
            combo.setMinimumContentsLength(8)
            combo.setSizePolicy(QSizePolicy.Ignored, QSizePolicy.Fixed)
            combo.setMinimumWidth(0)
            combo.setFixedHeight(ui_theme.INPUT_H)
            return combo

        def _make_tab_page():
            scroll = QScrollArea()
            scroll.setObjectName("inspectorScroll")
            scroll.setWidgetResizable(True)
            scroll.setFrameShape(QFrame.NoFrame)
            scroll.setHorizontalScrollBarPolicy(Qt.ScrollBarAlwaysOff)
            page = QWidget()
            page_lay = QVBoxLayout(page)
            # Leave room for the 8 px scrollbar so card borders are
            # never painted underneath it.
            page_lay.setContentsMargins(12, 12, 12, 12)
            page_lay.setSpacing(12)
            scroll.setWidget(page)
            return scroll, page_lay

        self._toggle_rows = {}

        def _toggle(checkbox, text: str = "", hint: str = ""):
            """Wrap a QCheckBox in a ToggleRow without changing behavior."""
            # Own the hidden checkbox so it is never a stray top-level
            # window; it must stay enabled-parented for state mirroring.
            checkbox.setParent(self)
            checkbox.hide()
            row = ToggleRow(text or checkbox.text(), hint, checkbox=checkbox)
            self._toggle_rows[checkbox] = row
            return row

        self.inspector_tabbar = SegmentedControl(
            [("Video", 0), ("Capture", 1), ("Integrations", 2), ("System", 3)],
            button_height=36,
            object_name="inspectorTabbar",
            equal_widths=False,
        )
        self.inspector_tabbar.setFixedHeight(ui_theme.CONTROL_H)
        dock_layout.addWidget(self.inspector_tabbar)

        self.inspector_tabs = QStackedWidget()
        self.inspector_tabs.setObjectName("inspectorStack")
        dock_layout.addWidget(self.inspector_tabs, 1)

        tab_video, lay_video = _make_tab_page()
        tab_rec, lay_rec = _make_tab_page()
        tab_integrations, lay_integrations = _make_tab_page()
        tab_app, lay_app = _make_tab_page()

        self.inspector_tabs.addWidget(tab_video)
        self.inspector_tabs.addWidget(tab_rec)
        self.inspector_tabs.addWidget(tab_integrations)
        self.inspector_tabs.addWidget(tab_app)
        self.inspector_tabbar.currentIndexChanged.connect(self._on_inspector_tab_changed)
        # --- Pinned EDID & Handshake footer (always visible) ---
        card_edid, grid_edid = _section("EDID & HANDSHAKE", "#38BDF8")
        card_edid.setObjectName("edidCard")
        self._card_edid = card_edid
        self._grid_edid = grid_edid
        grid_edid.setColumnStretch(0, 1)
        grid_edid.setColumnStretch(1, 1)

        if self.duo_mode:
            edid_mode_text = "Downstream Copy"
        else:
            edid_mode_text = self._edid_profile_label()
        self.lbl_edid_mode = QLabel()
        self.lbl_edid_mode.setObjectName("hintText")
        self.lbl_edid_mode.setTextFormat(Qt.RichText)
        self._set_edid_mode_text(edid_mode_text)
        self.lbl_edid_mode.setWordWrap(True)
        grid_edid.addWidget(self.lbl_edid_mode, 0, 0, 1, 2)

        # DUO bridge/copy segmented toggle: built for every card, shown on the DUO.
        self.seg_edid_mode = SegmentedControl(
            [("Bridge EDID", True), ("Downstream Copy", False)],
            button_height=ui_theme.BUTTON_H,
            object_name="segmentedControl",
        )
        self.seg_edid_mode._buttons[0].setToolTip(
            "Advertise the internal 4K60 bridge EDID to HDMI IN 1."
        )
        self.seg_edid_mode._buttons[1].setToolTip(
            "Copy the EDID of the display/AVR connected to HDMI OUT."
        )
        saved_bridge = bool(self.saved_cfg.get("duo_edid_bridge", True))
        self.seg_edid_mode.setCurrentIndex(0 if saved_bridge else 1)
        self.seg_edid_mode.currentDataChanged.connect(
            lambda bridge: self._duo_edid_action(bool(bridge))
        )
        self.seg_edid_mode.setVisible(False)
        grid_edid.addWidget(self.seg_edid_mode, 0, 0, 1, 2)

        btn_hpd = QPushButton("Pulse HPD")
        btn_hpd.setObjectName("btnGhost")
        btn_hpd.setCursor(Qt.PointingHandCursor)
        btn_hpd.setFixedHeight(ui_theme.BUTTON_H)
        # Tooltip and action follow the card (_apply_card_profile / _on_hpd_clicked).
        btn_hpd.clicked.connect(self._on_hpd_clicked)
        grid_edid.addWidget(btn_hpd, 1, 0, 1, 2)
        self.btn_edid_hpd = btn_hpd

        dock_layout.addWidget(card_edid)

        # =============================================================
        # TAB 1: VIDEO & AUDIO
        # =============================================================
        card_video, grid_video = _section("PICTURE & HDR", "#F287A7")
        grid_video.setColumnStretch(0, 1)

        self.combo_presets = _shrinkable(QComboBox())
        if self.vfio_mode:
            for text, key in EDID_PROFILES:
                display = "Default (4K60 / 1440p120)" if key == "default" else text
                self.combo_presets.addItem(display, key)
            saved_profile = self.saved_cfg.get("edid_profile", "default")
            custom_path = self.saved_cfg.get("edid_custom_path", "")
            if saved_profile == "custom":
                if custom_path and os.path.isfile(custom_path):
                    idx = self.combo_presets.findData("custom")
                    if idx >= 0:
                        self.combo_presets.setItemText(
                            idx, f"Custom: {os.path.basename(custom_path)}"
                        )
                else:
                    saved_profile = "default"
            idx = self.combo_presets.findData(saved_profile)
            if idx >= 0:
                self.combo_presets.setCurrentIndex(idx)
            self._presets_tooltip = (
                "256-byte EDID advertised to the console. Every profile "
                "supports L-PCM, Dolby Digital (AC-3) and DTS 5.1; "
                "compressed audio is decoded automatically. "
                "Applies live over IPC when the engine is running."
            )
            self.combo_presets.setToolTip(self._presets_tooltip)
        elif self.uvc_mode:
            self._set_uvc_presets([], self.saved_cfg.get("preset"))
        else:
            self.combo_presets.addItems(list(PRESETS.keys()))
            if "preset" in self.saved_cfg and self.saved_cfg["preset"] in PRESETS:
                self.combo_presets.setCurrentText(self.saved_cfg["preset"])
        self.combo_presets.activated.connect(self.on_preset_changed)
        self._presets_field = _stacked_field(
            "EDID Profile" if self.vfio_mode else "Format / Preset", self.combo_presets
        )
        self.lbl_duo_edid_note = _hint("EDID mode is managed in EDID & HANDSHAKE below.")
        self.lbl_duo_edid_note.setVisible(False)
        self._edid_slot = QWidget()
        edid_slot_lay = QVBoxLayout(self._edid_slot)
        edid_slot_lay.setContentsMargins(0, 0, 0, 0)
        edid_slot_lay.setSpacing(0)
        edid_slot_lay.addWidget(self._presets_field)
        edid_slot_lay.addWidget(self.lbl_duo_edid_note)
        grid_video.addWidget(self._edid_slot, 0, 0, 1, 2)
        self._update_edid_port_label()

        self.combo_aspect = _shrinkable(QComboBox())
        for text, key in ASPECT_OPTIONS:
            self.combo_aspect.addItem(text, key)
        saved_aspect = self.saved_cfg.get("aspect_ratio", "auto")
        idx = self.combo_aspect.findData(saved_aspect)
        if idx >= 0:
            self.combo_aspect.setCurrentIndex(idx)
        self.combo_aspect.setToolTip(
            "Forwarded as --aspect to gc573_user_streamer unless 'Auto (Native HDMI)' is selected."
        )
        self.combo_aspect.currentIndexChanged.connect(self.on_aspect_changed)
        grid_video.addWidget(
            _stacked_field(
                "Aspect Ratio",
                self.combo_aspect,
                "Overrides SDL2 presentation. Auto follows the native HDMI "
                "timing; 16:9 fixes anamorphic RetroTINK/OSSC modes.",
            ),
            1,
            0,
            1,
            2,
        )

        self.combo_scale = _shrinkable(QComboBox())
        for text, key in SCALE_OPTIONS:
            self.combo_scale.addItem(text, key)
        saved_scale = self.saved_cfg.get("scale_mode", "fit")
        scale_idx = self.combo_scale.findData(saved_scale)
        if scale_idx >= 0:
            self.combo_scale.setCurrentIndex(scale_idx)
        self.combo_scale.setToolTip(
            "Forwarded as --scale. Applies live over IPC while the "
            "engine runs. Hotkey 'L' in the gaming window cycles it."
        )
        self.combo_scale.currentIndexChanged.connect(self.on_scale_changed)
        grid_video.addWidget(
            _stacked_field(
                "Scaling Mode",
                self.combo_scale,
                "Integer Scale picks the largest whole multiple of the "
                "source (crisp pixels for retro/720p). Falls back to Aspect "
                "Fit when the monitor is smaller or the content is anamorphic.",
            ),
            2,
            0,
            1,
            2,
        )

        self.chk_hdr = QCheckBox("HDR → SDR Tonemapping")
        self.chk_hdr.setChecked(bool(self.saved_cfg.get("hdr_tonemap", True)))
        self.chk_hdr.setToolTip(
            "Maps BT.2020 PQ/HLG signals to BT.709 SDR for both the "
            "gaming window and OBS (Hotkey: H)."
        )
        self.chk_hdr.toggled.connect(self.on_hdr_toggled)
        grid_video.addWidget(_toggle(self.chk_hdr), 3, 0, 1, 2)

        # Hidden state holder; the IPC and settings paths keep using it.
        self.spin_hdr_exposure = QDoubleSpinBox(card_video)
        self.spin_hdr_exposure.setVisible(False)
        self.spin_hdr_exposure.setButtonSymbols(QAbstractSpinBox.NoButtons)
        self.spin_hdr_exposure.setRange(-2.0, 2.0)
        self.spin_hdr_exposure.setSingleStep(0.1)
        self.spin_hdr_exposure.setDecimals(1)
        self.spin_hdr_exposure.setValue(float(self.saved_cfg.get("hdr_exposure", 0.0)))
        self.spin_hdr_exposure.setEnabled(self.chk_hdr.isChecked())
        self.spin_hdr_exposure.valueChanged.connect(self.on_hdr_exposure_changed)

        self.slider_hdr_exposure = QSlider(Qt.Horizontal)
        self.slider_hdr_exposure.setAccessibleName("HDR Exposure")
        self.slider_hdr_exposure.setAccessibleDescription(
            "Adjust HDR to SDR exposure compensation in EV"
        )
        self.slider_hdr_exposure.setRange(-20, 20)
        self.slider_hdr_exposure.setValue(int(round(self.spin_hdr_exposure.value() * 10)))
        self.slider_hdr_exposure.setEnabled(self.chk_hdr.isChecked())
        self.slider_hdr_exposure.setToolTip(
            "Linear exposure bias for the tonemapper (-2.0 .. +2.0 EV)."
        )

        self.lbl_hdr_exposure = QLabel(f"{self.spin_hdr_exposure.value():+.1f} EV")
        self.lbl_hdr_exposure.setObjectName("numericValue")
        self.lbl_hdr_exposure.setFixedWidth(54)
        self.lbl_hdr_exposure.setAlignment(Qt.AlignCenter)

        self.btn_hdr_exp_reset = QPushButton("Reset")
        self.btn_hdr_exp_reset.setObjectName("btnGhost")
        self.btn_hdr_exp_reset.setFixedHeight(ui_theme.BUTTON_H)
        self.btn_hdr_exp_reset.setEnabled(self.chk_hdr.isChecked())
        self.btn_hdr_exp_reset.setToolTip("Reset exposure bias to 0.0 EV")
        self.btn_hdr_exp_reset.clicked.connect(lambda: self.spin_hdr_exposure.setValue(0.0))

        exposure_box = QWidget()
        exposure_lay = QVBoxLayout(exposure_box)
        exposure_lay.setContentsMargins(0, 0, 0, 2)
        exposure_lay.setSpacing(6)
        exposure_head = QHBoxLayout()
        exposure_head.setContentsMargins(0, 0, 0, 0)
        exposure_head.setSpacing(8)
        exposure_head.addWidget(
            _field("Exposure Bias", "Linear exposure bias for the tonemapper (-2.0 .. +2.0 EV).")
        )
        exposure_head.addStretch(1)
        exposure_head.addWidget(self.lbl_hdr_exposure)
        exposure_lay.addLayout(exposure_head)
        exposure_lay.addWidget(self.slider_hdr_exposure)
        self.btn_hdr_exp_reset.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Fixed)
        exposure_lay.addWidget(self.btn_hdr_exp_reset)

        def _on_exposure_slider(value: int):
            self.spin_hdr_exposure.setValue(value / 10.0)

        def _on_exposure_value(value: float):
            if not self.slider_hdr_exposure.isSliderDown():
                self.slider_hdr_exposure.blockSignals(True)
                self.slider_hdr_exposure.setValue(int(round(value * 10)))
                self.slider_hdr_exposure.blockSignals(False)
            self.lbl_hdr_exposure.setText(f"{value:+.1f} EV")

        self.slider_hdr_exposure.valueChanged.connect(_on_exposure_slider)
        self.slider_hdr_exposure.sliderReleased.connect(self._on_hdr_slider_released)
        self.spin_hdr_exposure.valueChanged.connect(_on_exposure_value)
        grid_video.addWidget(exposure_box, 4, 0, 1, 2)
        self._hdr_exposure_box = exposure_box
        lay_video.addWidget(card_video)

        # --- Frame Generation Card ---
        fg_head_right = QWidget()
        fg_hr_lay = QHBoxLayout(fg_head_right)
        fg_hr_lay.setContentsMargins(0, 0, 0, 0)
        fg_hr_lay.setSpacing(6)
        self.lbl_fg_ready = QLabel("Checking…")
        self.lbl_fg_ready.setObjectName("fieldLabel")
        fg_hr_lay.addWidget(self.lbl_fg_ready, 0, Qt.AlignVCenter)
        self.btn_fg_recheck = IconButton(
            "rotate",
            "Re-scan for the lsfg-vk Vulkan layer and lsfg-vk.dll",
            size=24,
            icon_size=12,
        )
        self.btn_fg_recheck.setStyleSheet(
            "QPushButton#iconButton {"
            " min-height: 22px; min-width: 22px;"
            " border: 1px solid #3F455C; border-radius: 6px;"
            " background-color: transparent; padding: 0px;"
            "}"
            "QPushButton#iconButton:hover {"
            " background-color: #262A3C; border-color: #3A3E54;"
            "}"
        )
        self.btn_fg_recheck.clicked.connect(self.on_fg_recheck)
        fg_hr_lay.addWidget(self.btn_fg_recheck, 0, Qt.AlignVCenter)

        card_fg, grid_fg = _section("FRAME GENERATION", "#BB96F3", fg_head_right)
        grid_fg.setColumnStretch(0, 1)

        lbl_fg_exp = QLabel("EXPERIMENTAL")
        lbl_fg_exp.setObjectName("fieldLabel")
        lbl_fg_exp.setStyleSheet(
            "color: #BB96F3; font-size: 11px; font-weight: 700;"
            " letter-spacing: 0.6px; margin-top: 0px; margin-bottom: 4px;"
        )
        card_fg.layout().insertWidget(1, lbl_fg_exp)

        self.combo_fg_backend = _shrinkable(QComboBox())
        for text, key in FRAMEGEN_BACKEND_OPTIONS:
            self.combo_fg_backend.addItem(text, key)
        be_idx = self.combo_fg_backend.findData(self.saved_cfg.get("fg_backend", "lsfg"))
        if be_idx >= 0:
            self.combo_fg_backend.setCurrentIndex(be_idx)
        self.combo_fg_backend.currentIndexChanged.connect(self.on_fg_backend_changed)
        grid_fg.addWidget(
            _stacked_field(
                "Engine",
                self.combo_fg_backend,
                "LSFG-VK uses Lossless Scaling's Vulkan layer for 2x/3x/4x frame generation.",
            ),
            0,
            0,
            1,
            2,
        )

        self._fg_ready_ok = False
        self._refresh_fg_readiness()

        self.combo_framegen = _shrinkable(QComboBox())
        for text, key in FRAMEGEN_OPTIONS:
            self.combo_framegen.addItem(text, key)
        fg_idx = self.combo_framegen.findData(self.saved_cfg.get("framegen_mode", "off"))
        if fg_idx >= 0:
            self.combo_framegen.setCurrentIndex(fg_idx)
        self.combo_framegen.setToolTip(
            "Forwarded as --framegen / --fg-mult. Applies live over IPC while the "
            "engine runs (hotkey 'g' cycles it)."
        )
        self.combo_framegen.currentIndexChanged.connect(self.on_framegen_changed)
        grid_fg.addWidget(
            _stacked_field(
                "Multiplier",
                self.combo_framegen,
                "Frame generation multiplier (Off / 2× / 3× / 4×). Enable '30 FPS Dedup' "
                "below when a console outputs a 30 FPS game in a 60 Hz HDMI container.",
            ),
            1,
            0,
            1,
            2,
        )

        h_flow = QHBoxLayout()
        h_flow.setContentsMargins(0, 0, 0, 0)
        h_flow.setSpacing(8)
        self.slider_flow = QSlider(Qt.Horizontal)
        self.slider_flow.setAccessibleName("Frame Generation Flow Scale")
        self.slider_flow.setAccessibleDescription("Adjust optical flow resolution scale percentage")
        self.slider_flow.setMinimumHeight(20)
        self.slider_flow.setRange(50, 100)
        self.slider_flow.setValue(int(round(float(self.saved_cfg.get("fg_flow_scale", 1.0)) * 100)))
        self.slider_flow.setToolTip("LSFGVK_FLOW_SCALE: 50% to 100%.")
        self.slider_flow.valueChanged.connect(self.on_flow_scale_changed)
        self.slider_flow.sliderReleased.connect(self._on_flow_slider_released)
        h_flow.addWidget(self.slider_flow, 1)

        self.lbl_flow = QLabel(f"{self.slider_flow.value()}%")
        self.lbl_flow.setObjectName("numericValue")
        self.lbl_flow.setFixedWidth(36)
        h_flow.addWidget(self.lbl_flow, 0, Qt.AlignVCenter)

        flow_box = QWidget()
        flow_lay = QVBoxLayout(flow_box)
        flow_lay.setContentsMargins(0, 0, 0, 0)
        flow_lay.setSpacing(6)
        flow_lay.addWidget(
            _field(
                "Flow Scale",
                "Optical-flow resolution used by LSFG. 100% is full quality; "
                "50-70% is recommended for 4K captures.",
            )
        )
        flow_lay.addLayout(h_flow)
        grid_fg.addWidget(flow_box, 2, 0, 1, 2)

        self.chk_fg_dedup = QCheckBox("30 FPS Dedup (PS5 / PS4)")
        self.chk_fg_dedup.setChecked(bool(self.saved_cfg.get("fg_dedup", False)))
        self.chk_fg_dedup.setToolTip(
            "Phase-locked 2:1 HDMI deduplicator for 30 FPS console games "
            "wrapped in a 60 Hz signal (e.g. 30→60/90/120 FPS)."
        )
        self.chk_fg_dedup.toggled.connect(self.on_fg_dedup_toggled)
        grid_fg.addWidget(_toggle(self.chk_fg_dedup), 3, 0, 1, 2)

        self.chk_fg_perf = QCheckBox("Performance Mode (LSFG)")
        self.chk_fg_perf.setChecked(bool(self.saved_cfg.get("fg_perf_mode", False)))
        self.chk_fg_perf.setToolTip(
            "LSFGVK_PERFORMANCE_MODE: less GPU load, at the cost of "
            "interpolation quality (disable for cleaner 3×/4×)."
        )
        self.chk_fg_perf.toggled.connect(self.on_fg_perf_toggled)
        grid_fg.addWidget(_toggle(self.chk_fg_perf), 4, 0, 1, 2)

        self.chk_fg_ll = QCheckBox("Low-Latency Swapchain (2×)")
        self.chk_fg_ll.setChecked(bool(self.saved_cfg.get("fg_low_latency", True)))
        self.chk_fg_ll.setToolTip(
            "Sets LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1 at 2× so lsfg-vk "
            "keeps minimal queue depth. Automatically relaxed at 3×/4×."
        )
        self.chk_fg_ll.toggled.connect(self.on_fg_low_latency_toggled)
        grid_fg.addWidget(_toggle(self.chk_fg_ll), 5, 0, 1, 2)

        self.lbl_fg_hz_warn = QLabel("")
        self.lbl_fg_hz_warn.setWordWrap(True)
        self.lbl_fg_hz_warn.setStyleSheet(
            f"color: {ui_theme.WARN}; font-size: 11px; font-weight: 600;"
        )
        self.lbl_fg_hz_warn.setVisible(False)
        grid_fg.addWidget(self.lbl_fg_hz_warn, 6, 0, 1, 2)

        self.combo_fg_hud = _shrinkable(QComboBox())
        for text, key in HUD_PROTECT_OPTIONS:
            self.combo_fg_hud.addItem(text, key)
        hud_idx = self.combo_fg_hud.findData(self.saved_cfg.get("fg_hud_preset", "auto"))
        if hud_idx >= 0:
            self.combo_fg_hud.setCurrentIndex(hud_idx)
        self.combo_fg_hud.currentIndexChanged.connect(self.on_fg_hud_preset_changed)
        grid_fg.addWidget(
            _stacked_field(
                "HUD Protection (Native)",
                self.combo_fg_hud,
                "Extra pinned static regions in RIFE/warp shaders (crosshair, subtitles, or 4 corners).",
            ),
            9,
            0,
            1,
            2,
        )

        self._sync_fg_backend_controls()

        self._refresh_idle_fg_status()
        self._card_fg = card_fg
        if not self.card_profile.supports_framegen:
            card_fg.setVisible(False)
        lay_video.addWidget(card_fg)
        if self.uvc_mode:
            usb_fg, grid_usb_fg = _section("FRAME GENERATION", "#F287A7")
            self.chk_uvc_framegen = QCheckBox("Frame Generation (Vulkan · Experimental)")
            self.chk_uvc_framegen.setChecked(self.saved_cfg.get("uvc_framegen") is True)
            self.chk_uvc_framegen.setToolTip(
                "Enable Vulkan frame generation for USB UVC playback (EverLive Native or LSFG-VK)."
            )
            self.chk_uvc_framegen.toggled.connect(self.on_uvc_framegen_toggled)
            grid_usb_fg.addWidget(_toggle(self.chk_uvc_framegen), 0, 0, 1, 2)

            self.combo_uvc_fg_backend = _shrinkable(QComboBox())
            self.combo_uvc_fg_backend.addItem("EverLive Native (Vulkan Compute)", "native")
            self.combo_uvc_fg_backend.addItem("LSFG-VK (External)", "lsfg")
            uvc_be = str(self.saved_cfg.get("uvc_fg_backend", "native")).lower()
            uvc_be_idx = self.combo_uvc_fg_backend.findData(uvc_be)
            if uvc_be_idx >= 0:
                self.combo_uvc_fg_backend.setCurrentIndex(uvc_be_idx)
            self.combo_uvc_fg_backend.currentIndexChanged.connect(self.on_uvc_fg_backend_changed)

            self.lbl_uvc_fg_ready = QLabel("")
            uvc_be_row = QWidget()
            uvc_be_lay = QHBoxLayout(uvc_be_row)
            uvc_be_lay.setContentsMargins(0, 0, 0, 0)
            uvc_be_lay.setSpacing(8)
            uvc_be_lay.addWidget(self.combo_uvc_fg_backend, 1)
            uvc_be_lay.addWidget(self.lbl_uvc_fg_ready, 0, Qt.AlignVCenter)
            grid_usb_fg.addWidget(
                _stacked_field("Backend", uvc_be_row),
                1,
                0,
                1,
                2,
            )

            self.combo_uvc_fg_mult = _shrinkable(QComboBox())
            for mult_val in (2, 3, 4):
                self.combo_uvc_fg_mult.addItem(f"{mult_val}×", mult_val)
            uvc_mult_idx = self.combo_uvc_fg_mult.findData(
                int(self.saved_cfg.get("uvc_fg_multiplier", 2))
            )
            if uvc_mult_idx >= 0:
                self.combo_uvc_fg_mult.setCurrentIndex(uvc_mult_idx)
            self.combo_uvc_fg_mult.currentIndexChanged.connect(self.on_uvc_fg_mult_changed)
            grid_usb_fg.addWidget(
                _stacked_field("Multiplier", self.combo_uvc_fg_mult),
                2,
                0,
            )

            self.chk_uvc_fg_dedup = QCheckBox("30 FPS Dedup")
            self.chk_uvc_fg_dedup.setChecked(self.saved_cfg.get("uvc_fg_dedup", True) is not False)
            self.chk_uvc_fg_dedup.setToolTip(
                "Drop repeated frames in 30-in-60 console feeds before frame generation. "
                "Disable for native 60 FPS sources (60 → 120/180)."
            )
            self.chk_uvc_fg_dedup.toggled.connect(self.on_uvc_fg_dedup_toggled)
            grid_usb_fg.addWidget(_toggle(self.chk_uvc_fg_dedup), 2, 1)

            self.combo_uvc_fg_hud = _shrinkable(QComboBox())
            for text, key in HUD_PROTECT_OPTIONS:
                self.combo_uvc_fg_hud.addItem(text, key)
            uvc_hud_idx = self.combo_uvc_fg_hud.findData(
                self.saved_cfg.get("fg_hud_preset", "auto")
            )
            if uvc_hud_idx >= 0:
                self.combo_uvc_fg_hud.setCurrentIndex(uvc_hud_idx)
            self.combo_uvc_fg_hud.currentIndexChanged.connect(self.on_uvc_fg_hud_changed)
            self.uvc_fg_hud_wrap = _stacked_field(
                "HUD Protection (Native)",
                self.combo_uvc_fg_hud,
            )
            grid_usb_fg.addWidget(self.uvc_fg_hud_wrap, 3, 0, 1, 2)

            self.lbl_uvc_framegen = QLabel()
            self.lbl_uvc_framegen.setWordWrap(True)
            grid_usb_fg.addWidget(self.lbl_uvc_framegen, 4, 0, 1, 2)
            self._refresh_uvc_fg_controls()
            lay_video.addWidget(usb_fg)

        ui_ctx["lay_video"] = lay_video
        ui_ctx["lay_rec"] = lay_rec
        ui_ctx["lay_integrations"] = lay_integrations
        ui_ctx["lay_app"] = lay_app
        ui_ctx["helpers"] = (_section, _toggle, _shrinkable, _stacked_field, _hint)
