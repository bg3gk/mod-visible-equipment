//! A local footer and a local details panel. Never bind package commands or
//! introduce a new entry in the game's observable collection.
use super::{Labels, Tree, attribute, literal};

const NS: &str = r#"xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
    xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
    xmlns:ls="clr-namespace:ls;assembly=Code"
    xmlns:b="http://schemas.microsoft.com/xaml/behaviors""#;
const FOCUS: &str = "{Binding FocusedElement.Tag, RelativeSource={RelativeSource AncestorType={x:Type ls:UIWidget}}, FallbackValue=None, TargetNullValue=None}";
const INDEX: &str = "{Binding Path=(ItemsControl.AlternationIndex), RelativeSource={RelativeSource AncestorType={x:Type ListBoxItem}}}";
const COUNT: &str =
    "{Binding AlternationCount, RelativeSource={RelativeSource AncestorType={x:Type ListBox}}}";
const ITEM: &str = "{Binding RelativeSource={RelativeSource AncestorType={x:Type ListBoxItem}}}";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// AlternationCount is explicitly bound to AvailableMods.Count in both
/// stock layouts. Virtualization does not guarantee visual child ordering.
pub(crate) fn index() -> String {
    format!(
        r#"<Grid {NS} x:Name="VEPosition" Visibility="Collapsed" IsHitTestVisible="False">
        <TextBlock x:Name="VEIndex" Text="{INDEX}"/>
        <TextBlock x:Name="VECount" Text="{COUNT}"/>
    </Grid>"#
    )
}

const ICON: &str = r##"
    <Border Width="240" Height="135" BorderThickness="2" BorderBrush="#FF937846">
        <Border.Background>
            <LinearGradientBrush StartPoint="0,0" EndPoint="1,1">
                <GradientStop Offset="0" Color="#FF151C22"/>
                <GradientStop Offset="0.5" Color="#FF35464D"/>
                <GradientStop Offset="1" Color="#FF0A141D"/>
            </LinearGradientBrush>
        </Border.Background>
        <Grid>
            <Path Stroke="#FFBD9B60" StrokeThickness="2" Data="M 6,66 L 40,66 119,8 198,66 232,66 M 40,66 L 119,124 198,66"/>
            <TextBlock Text="VE" FontSize="48" FontWeight="DemiBold" Foreground="#FFF1D9A7"
                       HorizontalAlignment="Center" VerticalAlignment="Center"/>
        </Grid>
    </Border>"##;

// Changing Margin on the container reserves one pixel-scroll interval,
// without resizing the actual preview, thumbnail or enable control. Drop the
// reservation as soon as the container is recycled, even between UI scans.
fn reserve(pad: bool) -> String {
    let (normal, extended) = if pad {
        ("4,0,0,4", "4,0,0,172")
    } else {
        ("0,0,44,16", "0,0,44,184")
    };
    format!(
        r#"
        <b:Interaction.Triggers>
            <b:DataTrigger Binding="{{Binding Text, ElementName=VEPlacement}}" Value="Last">
                <b:ChangePropertyAction TargetObject="{ITEM}" PropertyName="Margin" Value="{extended}"/>
            </b:DataTrigger>
            <b:DataTrigger Binding="{{Binding Text, ElementName=VEPlacement}}" Value="Released">
                <b:ChangePropertyAction TargetObject="{ITEM}" PropertyName="Margin" Value="{normal}"/>
                <b:ChangePropertyAction TargetName="VESelect" PropertyName="IsChecked" Value="False"/>
            </b:DataTrigger>
            <b:PropertyChangedTrigger Binding="{INDEX}">
                <b:ChangePropertyAction TargetName="VEPlacement" PropertyName="Text" Value="Released"/>
            </b:PropertyChangedTrigger>
            <b:PropertyChangedTrigger Binding="{COUNT}">
                <b:ChangePropertyAction TargetName="VEPlacement" PropertyName="Text" Value="Released"/>
            </b:PropertyChangedTrigger>
        </b:Interaction.Triggers>"#
    )
}

pub(crate) fn row(pad: bool, empty: bool, labels: Labels) -> String {
    let (cell, margin) = match (pad, empty) {
        (false, false) => (r#"Grid.ColumnSpan="2""#, "0,168,0,-168"),
        (true, false) => ("", "58,168,0,-168"),
        (false, true) => (r#"Grid.Row="2""#, "0"),
        (true, true) => (r#"Grid.Row="2""#, "134,0,0,0"),
    };
    let (width, height) = if pad { (1302, 164) } else { (1526, 152) };
    let font = if pad { 46 } else { 39 };
    let title_gap = if pad { 36 } else { 20 };
    let bg_top = if pad { "#206D5035" } else { "#006D5035" };
    let highlight = if pad { "#70FDDDA6" } else { "#25FFFFFF" };
    let reserve = match (empty, pad) {
        (false, _) => reserve(pad),
        (true, false) => String::new(),
        // With no packages, the game's initial focus target has no children.
        // Defer focus until the row is arranged, once on becoming available.
        (true, true) => r#"
        <b:Interaction.Triggers>
            <b:DataTrigger Binding="{Binding Text, ElementName=VEPlacement}" Value="Last">
                <ls:SetMoveFocusAction TargetObject="{Binding RelativeSource={RelativeSource AncestorType={x:Type ls:UIWidget}}}"
                    FocusElement="{Binding ElementName=VESelect}" DeferFocusAction="True"/>
            </b:DataTrigger>
        </b:Interaction.Triggers>"#.into(),
    };
    // Keep this trigger local to the footer. A request on ModList would bring
    // the selected package, not the independent VE button, back into view.
    let reveal = if !pad && !empty {
        r#"
    <TextBlock x:Name="VEReveal" Visibility="Collapsed" Text="Idle"/>
    <Border Width="0" Height="0" IsHitTestVisible="False">
        <b:Interaction.Triggers>
            <b:DataTrigger Binding="{Binding Text, ElementName=VEReveal}" Value="Requested">
                <ls:BringIntoViewAction TargetObject="{Binding ElementName=VESelect}"/>
            </b:DataTrigger>
        </b:Interaction.Triggers>
    </Border>"#
    } else {
        ""
    };
    let (pad_input, focus) = if pad {
        (
            r#"
            <b:Interaction.Triggers>
                <b:DataTrigger Binding="{Binding Path=(ls:MoveFocus.IsFocused), ElementName=VESelect}" Value="True">
                    <ls:BringIntoViewAction TargetObject="{Binding ElementName=VESelect}"/>
                </b:DataTrigger>
            </b:Interaction.Triggers>"#,
            r#"ls:MoveFocus.Focusable="True" ls:MoveFocus.FocusMovementModeUp="MainAxisTunnel"
            ls:MoveFocus.FocusForcedNextRightElement="{Binding ElementName=VESelect}""#,
        )
    } else {
        (
            r#"
            <b:Interaction.Triggers>
                <b:EventTrigger EventName="LostFocus">
                    <b:ChangePropertyAction PropertyName="IsChecked" Value="False"/>
                </b:EventTrigger>
                <b:EventTrigger EventName="Unloaded">
                    <b:ChangePropertyAction PropertyName="IsChecked" Value="False"/>
                </b:EventTrigger>
            </b:Interaction.Triggers>"#,
            r#"ls:MoveFocus.Focusable="False""#,
        )
    };
    let selected = if pad {
        "ls:MoveFocus.IsFocused"
    } else {
        "IsChecked"
    };
    let active = attribute(&labels.text("installed.active"));
    let title = attribute(&labels.text("mod.title"));
    format!(
        r##"
<Grid {NS} x:Name="VEInstalled" HorizontalAlignment="Left" VerticalAlignment="Top" {cell}>
    <TextBlock x:Name="VEPlacement" Visibility="Collapsed" Text="Idle"/>
    <Grid x:Name="VEEntry" Width="{width}" Height="{height}" HorizontalAlignment="Left"
          VerticalAlignment="Top" Margin="{margin}">
    <Grid.Style>
        <Style TargetType="Grid">
            <Style.Triggers>
                <DataTrigger Binding="{{Binding Text, ElementName=VEPlacement}}" Value="Released">
                    <Setter Property="Visibility" Value="Collapsed"/>
                </DataTrigger>
            </Style.Triggers>
        </Style>
    </Grid.Style>
    {reserve}
    <ToggleButton x:Name="VESelect" Tag="VEInstalled" DataContext="{{x:Null}}" ClickMode="Press"
        Focusable="True" {focus}>
        {pad_input}
        <ToggleButton.Template>
            <ControlTemplate TargetType="ToggleButton">
                <Border x:Name="Frame" BorderThickness="4" BorderBrush="Transparent" Padding="6,0,52,0">
                    <Border.Background>
                        <LinearGradientBrush StartPoint="1,0" EndPoint="1,1">
                            <GradientStop Offset="0" Color="{bg_top}"/>
                            <GradientStop Offset="1" Color="#406D5035"/>
                        </LinearGradientBrush>
                    </Border.Background>
                    <Grid>
                        <Grid.ColumnDefinitions>
                            <ColumnDefinition Width="242"/>
                            <ColumnDefinition Width="*"/>
                            <ColumnDefinition Width="Auto"/>
                        </Grid.ColumnDefinitions>
                        {ICON}
                        <StackPanel Grid.Column="1" VerticalAlignment="Center" Margin="{title_gap},0">
                            <TextBlock Text="{title}" FontSize="{font}" Foreground="#FFFFF5E5"/>
                            <TextBlock Text="Gwynerva  ·  v{VERSION}" FontSize="{font}" Foreground="#FFF2E5D1"/>
                        </StackPanel>
                        <TextBlock Grid.Column="2" Text="{active}" Foreground="#FFBDDBB1" FontSize="39"
                            VerticalAlignment="Center"/>
                    </Grid>
                </Border>
                <ControlTemplate.Triggers>
                    <Trigger Property="IsMouseOver" Value="True">
                        <Setter TargetName="Frame" Property="Background" Value="#275C3D19"/>
                    </Trigger>
                    <Trigger Property="{selected}" Value="True">
                        <Setter TargetName="Frame" Property="Background" Value="{highlight}"/>
                        <Setter TargetName="Frame" Property="BorderBrush" Value="#B5F8E6BC"/>
                    </Trigger>
                </ControlTemplate.Triggers>
            </ControlTemplate>
        </ToggleButton.Template>
    </ToggleButton>
    {reveal}
    </Grid>
</Grid>"##
    )
}

// Controller action buttons operate on SelectedMod even when focus leaves
// the package. Disable their parent in the focus event itself. Keep its layout
// space, bindings and all per-button state intact. The adjacent details panel
// contains focusable actions for the previous package and needs the same guard.
pub(crate) fn guard(buttons: bool) -> String {
    let ty = if buttons { "StackPanel" } else { "Grid" };
    let host =
        format!("{{Binding RelativeSource={{RelativeSource AncestorType={{x:Type {ty}}}}}}}");
    // A loaded fragment's root is not a reliable ElementName target in Noesis.
    // Declare state before the trigger owner, inside the same namescope. Neither
    // DockPanel nor Border can shadow the Grid/StackPanel ancestor we protect.
    format!(
        r#"
<DockPanel {NS} x:Name="VEGuard" Width="0" Height="0" IsHitTestVisible="False">
    <TextBlock x:Name="VEGuardState" Visibility="Collapsed" Text="Released"/>
    <Border>
        <b:Interaction.Triggers>
            <b:DataTrigger Binding="{FOCUS}" Value="VEInstalled">
                <b:ChangePropertyAction TargetName="VEGuardState" PropertyName="Text" Value="Held"/>
                <b:ChangePropertyAction TargetObject="{host}" PropertyName="IsEnabled" Value="False"/>
                <b:ChangePropertyAction TargetObject="{host}" PropertyName="Opacity" Value="0"/>
            </b:DataTrigger>
            <b:DataTrigger Binding="{FOCUS}" Value="VEInstalled" Comparison="NotEqual">
                <b:Interaction.Behaviors>
                    <b:ConditionBehavior>
                        <b:ConditionalExpression>
                            <b:ComparisonCondition LeftOperand="{{Binding Text, ElementName=VEGuardState}}" Operator="Equal" RightOperand="Held"/>
                        </b:ConditionalExpression>
                    </b:ConditionBehavior>
                </b:Interaction.Behaviors>
                <b:ChangePropertyAction TargetObject="{host}" PropertyName="Opacity" Value="1"/>
                <b:ChangePropertyAction TargetObject="{host}" PropertyName="IsEnabled" Value="True"/>
                <b:ChangePropertyAction TargetName="VEGuardState" PropertyName="Text" Value="Released"/>
            </b:DataTrigger>
        </b:Interaction.Triggers>
    </Border>
</DockPanel>"#
    )
}

pub(crate) fn details(pad: bool, labels: Labels) -> String {
    let placement = if pad {
        r#"Grid.Row="1" Grid.Column="2" Grid.RowSpan="2" Width="1284""#
    } else {
        r#"Grid.Row="2" Grid.Column="1" Width="1124" Margin="0,-100,0,0""#
    };
    let trigger = if pad {
        FOCUS
    } else {
        "{Binding Text, ElementName=VESelected}"
    };
    let mut tree = Tree(format!(
        r##"
<Grid {NS} x:Name="VEInfo" {placement} HorizontalAlignment="Left" Panel.ZIndex="2">
    <TextBlock x:Name="VEAvailable" Visibility="Collapsed" Text="{{Binding Data.AvailableMods.Count}}"/>
    <TextBlock x:Name="VESelected" Visibility="Collapsed" Text="Package"/>
    <TextBlock x:Name="VEFocus" Visibility="Collapsed" Text="{FOCUS}"/>
    <Border x:Name="VEBody" BorderThickness="2" BorderBrush="#AA96794C" Background="#FF120F0F"
            Padding="64,74" CornerRadius="10">
        <Border.Style>
            <Style TargetType="Border">
                <Setter Property="Visibility" Value="Collapsed"/>
                <Style.Triggers>
                    <DataTrigger Binding="{trigger}" Value="VEInstalled">
                        <Setter Property="Visibility" Value="Visible"/>
                    </DataTrigger>
                    <DataTrigger Binding="{{Binding InDetailsView}}" Value="True">
                        <Setter Property="Visibility" Value="Collapsed"/>
                    </DataTrigger>
                </Style.Triggers>
            </Style>
        </Border.Style>
        <StackPanel>
            <TextBlock Text="{title}" FontSize="60" FontWeight="DemiBold" Foreground="#FFF2DBAD" Margin="0,0,0,38"/>
            <Viewbox Height="480">{ICON}</Viewbox>
            <TextBlock Text="Gwynerva  ·  v{VERSION}" FontSize="48" Foreground="#FFDEBE89" Margin="0,44,0,10"/>
            <TextBlock Text="{active}" FontSize="40" Foreground="#FFBDDBB1" Margin="0,0,0,36"/>
            <Rectangle Height="2" Fill="#AA96794C" Margin="0,0,0,36"/>
"##,
        title = attribute(&labels.text("mod.title")),
        active = attribute(&labels.line(
            &labels.text("installed.native"),
            &labels.text("installed.active")
        ))
    ));
    tree.leaf(
        "TextBlock",
        &[
            ("Text", &literal(&labels.text("mod.description"))),
            ("TextWrapping", "Wrap"),
            ("FontSize", "44"),
            ("Foreground", "#FFE9DECC"),
            ("Margin", "0,0,0,52"),
        ],
    );
    tree.leaf(
        "TextBlock",
        &[
            (
                "Text",
                &literal(&labels.format("installed.shortcut", [("key", "Shift+F11")])),
            ),
            ("FontSize", "42"),
            ("Foreground", "#FFE2BD7D"),
            ("TextWrapping", "Wrap"),
        ],
    );
    if pad {
        for event in ["UIAccept", "UIDelete", "UISwitchMode", "UICancel"] {
            let mut attributes = vec![
                ("BoundEvent", event),
                ("EatInput", "True"),
                ("Focusable", "False"),
                ("Height", "0"),
                ("IsEnabled", "{Binding IsVisible, ElementName=VEBody}"),
            ];
            if event == "UICancel" {
                attributes.extend([
                    ("Command", "{Binding CustomEvent}"),
                    ("CommandParameter", "CloseWidget"),
                ]);
            }
            tree.leaf("ls:LSInputBinding", &attributes);
        }
    }
    tree.0.push_str("</StackPanel></Border></Grid>");
    tree.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_row_and_details_for_every_locale() {
        for &labels in crate::ui::language::LANGUAGES.iter() {
            for pad in [false, true] {
                let info = details(pad, labels);
                for part in [
                    "Gwynerva",
                    VERSION,
                    "Shift+F11",
                    &labels.text("installed.active"),
                    &labels.text("mod.description"),
                ] {
                    assert!(info.contains(part), "{part}");
                }
                for empty in [false, true] {
                    let row = row(pad, empty, labels);
                    assert!(row.contains("Visible Equipment"));
                    assert!(row.contains(r#"DataContext="{x:Null}""#));
                    assert_eq!(row.contains("ListBoxItem"), !empty);
                    for markup in [&row, &info] {
                        assert!(markup.len() <= 65536);
                        for forbidden in [
                            "SelectedItem",
                            "SelectedMod",
                            "VMModPreview",
                            "ItemsSource",
                            "ToggleMod",
                            "EnableAllCommand",
                            "UninstallMod",
                        ] {
                            assert!(!markup.contains(forbidden));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn row_is_visible_on_first_mount_before_placement_is_resolved() {
        for pad in [false, true] {
            for empty in [false, true] {
                let row = row(pad, empty, crate::ui::language::labels());
                let (parent, entry) = row.split_once(r#"x:Name="VEEntry""#).unwrap();
                assert!(parent.contains(r#"x:Name="VEPlacement""#));
                let (style, rest) = entry.split_once("<Style.Triggers>").unwrap();
                assert!(!style.contains("Collapsed"));
                assert!(rest.contains(r#"ElementName=VEPlacement}" Value="Released""#));
            }
        }
    }

    #[test]
    fn only_the_mouse_footer_gets_a_deferred_reveal() {
        let row = |pad, empty| row(pad, empty, crate::ui::language::labels());
        let footer = row(false, false);
        let (_, trigger) = footer.split_once(r#"x:Name="VEReveal""#).unwrap();
        assert!(trigger.contains(r#"Value="Requested""#));
        assert!(
            trigger
                .contains(r#"BringIntoViewAction TargetObject="{Binding ElementName=VESelect}""#)
        );
        assert_eq!(footer.matches("BringIntoViewAction").count(), 1);
        assert!(!row(false, true).contains("BringIntoViewAction"));
        for empty in [false, true] {
            let controller = row(true, empty);
            assert!(!controller.contains("VEReveal"));
            assert_eq!(controller.matches("BringIntoViewAction").count(), 1);
            assert!(controller.contains("(ls:MoveFocus.IsFocused)"));
        }
    }

    #[test]
    fn guard_state_precedes_triggers_without_shadowing_the_stock_host() {
        for (buttons, host) in [(true, "StackPanel"), (false, "Grid")] {
            let guard = guard(buttons);
            let (before, triggers) = guard.split_once("<b:Interaction.Triggers>").unwrap();
            assert!(!before.contains(&format!("<{host}")));
            assert!(triggers.contains(&format!("AncestorType={{x:Type {host}}}")));
            let (_, after_state) = before.split_once(r#"x:Name="VEGuardState""#).unwrap();
            assert!(after_state.contains(r#"Text="Released""#));
            assert!(after_state.contains("<Border>"));
            assert!(triggers.contains("{Binding Text, ElementName=VEGuardState}"));
            for state in ["Held", "Released"] {
                assert!(triggers.contains(&format!(
                    r#"TargetName="VEGuardState" PropertyName="Text" Value="{state}""#
                )));
            }
        }
    }

    #[test]
    fn focus_guards_are_synchronous_and_restore_stock_actions() {
        for buttons in [false, true] {
            let guard = guard(buttons);
            assert!(guard.contains(FOCUS));
            for value in ["True", "False"] {
                assert!(guard.contains(&format!(r#"PropertyName="IsEnabled" Value="{value}""#)));
            }
        }
        let info = details(true, crate::ui::language::labels());
        for event in ["UIAccept", "UIDelete", "UISwitchMode", "UICancel"] {
            assert_eq!(info.matches(event).count(), 1);
        }
        assert_eq!(info.matches("Command=").count(), 1);
        assert!(info.contains("CloseWidget"));
    }
}
