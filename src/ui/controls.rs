//! Declarative descriptions of just the controls being mounted. A tiny writer
//! produces an in-memory stream for the game's own parser. Only VE's local templates
//! are created. The inherited font and images come from the game's own theme.
use super::language::Labels;
use crate::settings::Mode;

// A translator supplies plain text, never a Noesis markup extension.
fn literal(value: &str) -> String {
    if value.trim_start().starts_with('{') {
        format!("{{}}{value}")
    } else {
        value.to_owned()
    }
}

fn attribute(value: &str) -> String {
    literal(value)
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[derive(Default)]
struct Tree(String);

impl Tree {
    fn open(&mut self, tag: &str, attributes: &[(&str, &str)]) {
        self.0.push('<');
        self.0.push_str(tag);
        for (name, value) in attributes {
            self.0.push(' ');
            self.0.push_str(name);
            self.0.push_str("=\"");
            for ch in value.chars() {
                match ch {
                    '&' => self.0.push_str("&amp;"),
                    '"' => self.0.push_str("&quot;"),
                    '<' => self.0.push_str("&lt;"),
                    '>' => self.0.push_str("&gt;"),
                    _ => self.0.push(ch),
                }
            }
            self.0.push('"');
        }
        self.0.push('>');
    }
    fn close(&mut self, tag: &str) {
        self.0.push_str("</");
        self.0.push_str(tag);
        self.0.push('>');
    }
    fn node(&mut self, tag: &str, attrs: &[(&str, &str)], inner: impl FnOnce(&mut Self)) {
        self.open(tag, attrs);
        inner(self);
        self.close(tag);
    }
    fn leaf(&mut self, tag: &str, attrs: &[(&str, &str)]) {
        self.node(tag, attrs, |_| {});
    }
    fn binding(&mut self, key: &str, path: &str) {
        self.leaf(
            "TextBlock",
            &[("x:Name", key), ("Visibility", "Collapsed"), ("Text", path)],
        );
    }
    fn color(&mut self, property: &str, color: &str) {
        self.leaf(
            "Setter",
            &[
                ("TargetName", "Frame"),
                ("Property", property),
                ("Value", color),
            ],
        );
    }
    fn pad_template(&mut self, menu_cursor: bool) {
        self.node(
            "ControlTemplate",
            &[("TargetType", "{x:Type ls:LSToggleButton}")],
            |tree| {
                tree.node(
                    "Border",
                    &[
                        ("x:Name", "Frame"),
                        ("Background", "#D3221810"),
                        ("BorderBrush", "#88966F3C"),
                        ("BorderThickness", "2"),
                        ("CornerRadius", "6"),
                        ("Padding", "20,6"),
                    ],
                    |tree| {
                        tree.leaf(
                            "ContentPresenter",
                            &[
                                ("VerticalAlignment", "Center"),
                                ("HorizontalAlignment", "Stretch"),
                            ],
                        );
                    },
                );
                tree.node("ControlTemplate.Triggers", &[], |tree| {
                    if menu_cursor {
                        tree.node(
                            "Trigger",
                            &[("Property", "IsChecked"), ("Value", "True")],
                            |tree| {
                                tree.color("BorderBrush", "#FFF5CC80");
                                tree.color("Background", "#DF392414");
                            },
                        );
                        return;
                    }
                    let focus = concat!(
                        "{Binding RelativeSource={RelativeSource Mode=TemplatedParent}, ",
                        "Path=(ls:MoveFocus.IsFocused)}"
                    );
                    tree.node(
                        "DataTrigger",
                        &[("Binding", focus), ("Value", "True")],
                        |tree| {
                            tree.color("BorderBrush", "#FFF5CC80");
                            tree.color("Background", "#DF392414");
                        },
                    );
                    tree.node(
                        "Trigger",
                        &[("Property", "IsFocused"), ("Value", "True")],
                        |tree| tree.color("BorderBrush", "#FFF5CC80"),
                    );
                });
            },
        );
    }
}
const PRESENTATION: &str = "http://schemas.microsoft.com/winfx/2006/xaml/presentation";
const LANGUAGE: &str = "http://schemas.microsoft.com/winfx/2006/xaml";

pub(crate) mod installed;
pub(crate) mod preferences;

pub(crate) fn controller(slot: usize) -> String {
    let id = format!("VEInventorySlot{slot}");
    let mut tree = Tree::default();
    let attrs = [
        ("xmlns", PRESENTATION),
        ("xmlns:x", LANGUAGE),
        ("xmlns:ls", "clr-namespace:ls;assembly=Code"),
        ("x:Name", &id),
        ("HorizontalContentAlignment", "Stretch"),
        ("MinHeight", "64"),
        ("Margin", "0,0,0,8"),
        ("Foreground", "#FFDCCA99"),
        ("Focusable", "True"),
        ("ls:MoveFocus.Focusable", "True"),
    ];
    let user = concat!(
        "{Binding DataContext.CurrentPlayer.UserId, ",
        "RelativeSource={RelativeSource AncestorType={x:Type ls:UIWidget}}}"
    );
    let owner = concat!(
        "{Binding DataContext.CurrentPlayer.SelectedCharacter.EntityUUID, ",
        "RelativeSource={RelativeSource AncestorType={x:Type ls:UIWidget}}}"
    );
    let focus = format!("{{Binding Path=(ls:MoveFocus.IsFocused), ElementName={id}}}");
    tree.node("ls:LSToggleButton", &attrs, |tree| {
        tree.node("ls:LSToggleButton.Template", &[], |tree| {
            tree.pad_template(false)
        });
        tree.node("StackPanel", &[], |tree| {
            tree.binding("VEUser", user);
            tree.binding("VEFocused", &focus);
            tree.binding("VEOwner", owner);
            tree.leaf(
                "TextBlock",
                &[("x:Name", "VETarget"), ("Visibility", "Collapsed")],
            );
            tree.leaf(
                "TextBlock",
                &[
                    ("x:Name", &format!("VELabel{slot}")),
                    ("FontSize", "30"),
                    ("TextWrapping", "Wrap"),
                    ("Text", "…"),
                ],
            );
        });
    });
    tree.0
}

/// Resolve ownership on the equipment panel. A slot's data context instead
/// describes the item stack, which can be absent, dragged or newly replaced.
pub(crate) const OWNER: &str = r#"
<Grid xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
      xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
      x:Name="VEOwnerInfo" Visibility="Collapsed" IsHitTestVisible="False">
    <TextBlock x:Name="VEOwner" Text="{Binding EntityUUID}"/>
    <TextBlock x:Name="VESelected" Text="{Binding SelectedCharacter.EntityUUID}"/>
</Grid>"#;

pub(crate) const STATES: [&str; 4] = ["Always", "Current", "World", "Never"];

/// This grid is inserted into the actual slot's template root. The built-in
/// widget opens and dismisses the context menu, including its UICancel action.
/// Their state belongs to this namescope, independent of any other inventory.
pub(crate) fn keyboard(slot: usize, labels: Labels) -> String {
    let mut tree = Tree::default();
    tree.0.push_str(
        r##"
<Grid xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
      xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
      xmlns:ls="clr-namespace:ls;assembly=Code"
      xmlns:b="http://schemas.microsoft.com/xaml/behaviors"
      x:Name="VEVisibility" VerticalAlignment="Top" HorizontalAlignment="Left"
      Panel.ZIndex="40" Width="40" Height="40" Margin="2,2,0,0">
    <TextBlock x:Name="VEState" Visibility="Collapsed" Text="Pending"/>
    <TextBlock x:Name="VETarget" Visibility="Collapsed" Text=""/>
"##,
    );
    tree.open(
        "ToggleButton",
        &[
            ("x:Name", "VEOpen"),
            ("Focusable", "False"),
            ("IsChecked", "False"),
            ("Width", "40"),
            ("Height", "40"),
            ("ClickMode", "Press"),
        ],
    );
    tree.0.push_str(r##"
        <ToggleButton.Style>
            <Style TargetType="ToggleButton">
                <Setter Property="Opacity" Value="0"/>
                <Style.Triggers>
                    <DataTrigger Binding="{Binding IsMouseOver, RelativeSource={RelativeSource FindAncestor, AncestorType={x:Type ls:LSButton}}}" Value="True">
                        <Setter Property="Opacity" Value="1"/>
                    </DataTrigger>
                    <Trigger Property="IsMouseOver" Value="True">
                        <Setter Property="Opacity" Value="1"/>
                    </Trigger>
                    <Trigger Property="IsChecked" Value="True">
                        <Setter Property="Opacity" Value="1"/>
                    </Trigger>
                    <DataTrigger Binding="{Binding Text, ElementName=VEState}" Value="Pending">
                        <Setter Property="IsEnabled" Value="False"/>
                        <Setter Property="IsHitTestVisible" Value="False"/>
                    </DataTrigger>
                </Style.Triggers>
            </Style>
        </ToggleButton.Style>
        <ToggleButton.Template>
            <ControlTemplate TargetType="ToggleButton">
                <Grid Background="#F20A0605">
                    <Image x:Name="Frame" Source="pack://application:,,,/Core;component/Assets/Equipment/toggle_visibility_d_active.png"/>
                    <ContentPresenter IsHitTestVisible="False" HorizontalAlignment="Center" VerticalAlignment="Center"/>
                </Grid>
                <ControlTemplate.Triggers>
                    <Trigger Property="IsMouseOver" Value="True">
                        <Setter TargetName="Frame" Property="Source" Value="pack://application:,,,/Core;component/Assets/Equipment/toggle_visibility_h_active.png"/>
                    </Trigger>
                    <Trigger Property="IsChecked" Value="True">
                        <Setter TargetName="Frame" Property="Source" Value="pack://application:,,,/Core;component/Assets/Equipment/toggle_visibility_h_active.png"/>
                    </Trigger>
                    <Trigger Property="IsPressed" Value="True">
                        <Setter TargetName="Frame" Property="Opacity" Value="0.60"/>
                    </Trigger>
                    <Trigger Property="IsEnabled" Value="False">
                        <Setter Property="Opacity" Value="0.42"/>
                    </Trigger>
                </ControlTemplate.Triggers>
            </ControlTemplate>
        </ToggleButton.Template>
        <Image IsHitTestVisible="False">
            <Image.Style>
                <Style TargetType="Image">
                    <Setter Property="Stretch" Value="None"/>
                    <Setter Property="Source" Value="pack://application:,,,/Core;component/Assets/Equipment/ico_visibility_d.png"/>
                    <Style.Triggers>
"##);
    let set_icon = if slot < 2 { "meleeSet" } else { "rangedSet" };
    let current = format!("CharacterPanel_c/c_ico_equipment_{set_icon}_h");
    for (state, icon) in [
        (STATES[1], current.as_str()),
        (STATES[2], "Equipment/ico_visibility_dialogueNone_d"),
        (STATES[3], "Equipment/ico_visibility_none_d"),
    ] {
        tree.node(
            "DataTrigger",
            &[
                ("Binding", "{Binding Text, ElementName=VEState}"),
                ("Value", state),
            ],
            |tree| {
                let source = format!("pack://application:,,,/Core;component/Assets/{icon}.png");
                tree.leaf("Setter", &[("Property", "Source"), ("Value", &source)]);
                if state == STATES[1] {
                    for (prop, value) in [("Stretch", "Uniform"), ("Width", "30"), ("Height", "30")]
                    {
                        tree.leaf("Setter", &[("Property", prop), ("Value", value)]);
                    }
                }
            },
        );
    }
    tree.0.push_str(r##"
                    </Style.Triggers>
                </Style>
            </Image.Style>
        </Image>
        <b:Interaction.Triggers>
            <b:EventTrigger EventName="Checked">
                <b:InvokeCommandAction Command="{Binding ShowContextMenuCommand, RelativeSource={RelativeSource AncestorType={x:Type ls:UIWidget}}}" CommandParameter="{Binding ElementName=VEAnchor}"/>
            </b:EventTrigger>
            <b:EventTrigger EventName="Unchecked">
                <b:Interaction.Behaviors>
                    <b:ConditionBehavior>
                        <b:ConditionalExpression>
                            <b:ComparisonCondition LeftOperand="{Binding IsOpen, ElementName=VEMenu}" Operator="Equal" RightOperand="True"/>
                        </b:ConditionalExpression>
                    </b:ConditionBehavior>
                </b:Interaction.Behaviors>
                <b:InvokeCommandAction Command="{Binding HideContextMenuCommand, RelativeSource={RelativeSource AncestorType={x:Type ls:UIWidget}}}"/>
            </b:EventTrigger>
            <b:EventTrigger EventName="Unloaded">
                <b:ChangePropertyAction PropertyName="IsChecked" Value="False"/>
            </b:EventTrigger>
        </b:Interaction.Triggers>
    </ToggleButton>
    <Grid x:Name="VEAnchor" IsHitTestVisible="False">
        <Grid.ContextMenu>
            <ls:ContextMenu x:Name="VEMenu" Placement="Right">
                <b:Interaction.Triggers>
                    <b:EventTrigger EventName="Closed">
                        <b:ChangePropertyAction TargetName="VEOpen" PropertyName="IsChecked" Value="False"/>
                    </b:EventTrigger>
                </b:Interaction.Triggers>
                <ls:ContextMenuItem>
                    <ls:ContextMenuItem.Template>
                        <ControlTemplate TargetType="{x:Type ls:ContextMenuItem}">
                            <ContentPresenter Content="{TemplateBinding Header}"/>
                        </ControlTemplate>
                    </ls:ContextMenuItem.Template>
                    <ls:ContextMenuItem.Header>
                        <StackPanel>
"##);
    for (i, mode) in Mode::ALL.into_iter().enumerate() {
        row(&mut tree, i, &labels.mode(mode));
    }
    row(&mut tree, 4, &labels.text("settings.default"));
    row(&mut tree, 5, &labels.text("settings.title"));
    tree.0.push_str(
        r#"
                        </StackPanel>
                    </ls:ContextMenuItem.Header>
                </ls:ContextMenuItem>
            </ls:ContextMenu>
        </Grid.ContextMenu>
    </Grid>
</Grid>"#,
    );
    tree.0
}

fn row(tree: &mut Tree, index: usize, label: &str) {
    tree.open(
        "ToggleButton",
        &[
            ("x:Name", &format!("VEChoice{index}")),
            ("Content", &literal(label)),
            ("Focusable", "False"),
            ("HorizontalContentAlignment", "Stretch"),
        ],
    );
    tree.0.push_str(r##"
        <ToggleButton.Template>
            <ControlTemplate TargetType="ToggleButton">
                <ls:LSNineSliceImage x:Name="BackgroundImage" Slices="48 40 48 1"
                    ImageSource="pack://application:,,,/Core;component/Assets/ContextMenu/contextMenu_itemFrame.png">
                    <Grid x:Name="Surface" Background="Transparent" MinHeight="52" Margin="12,3,25,6">
                        <Path x:Name="Mark" HorizontalAlignment="Left" VerticalAlignment="Center"
                            Width="30" Height="23" Stretch="Uniform" Stroke="#FFFFD680" StrokeThickness="5" Data="M 2,11 L 10,19 L 27,2" Visibility="Hidden"/>
                        <TextBlock Text="{TemplateBinding Content}" Margin="44,0,0,0" TextWrapping="Wrap"
                            MaxWidth="700" HorizontalAlignment="Left" VerticalAlignment="Center"
                            Foreground="{DynamicResource LS_ActivePanelFontColor}" FontSize="{DynamicResource DefaultFontSize}"/>
                    </Grid>
                </ls:LSNineSliceImage>
                <ControlTemplate.Triggers>
                    <Trigger Property="IsMouseOver" Value="True">
                        <Setter TargetName="Surface" Property="Background" Value="#805C3D19"/>
                        <Setter TargetName="BackgroundImage" Property="ImageSource" Value="pack://application:,,,/Core;component/Assets/ContextMenu/contextMenu_itemSelector.png"/>
                    </Trigger>
                    <Trigger Property="IsPressed" Value="True">
                        <Setter TargetName="BackgroundImage" Property="Opacity" Value="0.75"/>
                    </Trigger>
                    <Trigger Property="IsChecked" Value="True">
                        <Setter TargetName="Mark" Property="Visibility" Value="Visible"/>
                    </Trigger>
                </ControlTemplate.Triggers>
            </ControlTemplate>
        </ToggleButton.Template>
    </ToggleButton>"##,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localized_content_is_plain_text_in_noesis() {
        let text = r#"{Binding Secret} & "quoted" <Grid/>"#;
        let escaped = "{}{Binding Secret} &amp; &quot;quoted&quot; &lt;Grid/&gt;";
        assert_eq!(attribute(text), escaped);
        let mut tree = Tree::default();
        row(&mut tree, 0, text);
        assert!(tree.0.contains(escaped));
    }
    #[test]
    fn popup_for_each_slot_and_locale() {
        for &labels in super::super::language::LANGUAGES.iter() {
            for i in 0..4 {
                let text = keyboard(i, labels);
                assert!(text.len() < 65536);
                assert!(text.contains(r#"ClickMode="Press""#));
                let pending = text
                    .split_once(r#"ElementName=VEState}" Value="Pending">"#)
                    .unwrap()
                    .1
                    .split_once("</DataTrigger>")
                    .unwrap()
                    .0;
                assert!(pending.contains(r#"Property="IsHitTestVisible" Value="False""#));
                assert_eq!(text.matches("<ls:ContextMenu ").count(), 1);
                assert!(text.contains("ShowContextMenuCommand"));
                assert!(text.contains(&labels.text("settings.title")));
                assert!(text.contains(&labels.text("settings.default")));
                assert!(text.contains("VEChoice4") && text.contains("VEChoice5"));
                for (j, mode) in Mode::ALL.into_iter().enumerate() {
                    assert_eq!(text.matches(&format!("VEChoice{j}")).count(), 1);
                    assert!(text.contains(&labels.mode(mode)));
                }
                assert!(controller(i).contains(&format!("VEInventorySlot{i}")));
            }
        }
    }
}
