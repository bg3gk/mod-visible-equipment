//! The same preferences menu is used by every inventory and the keyboard shortcut.
//! Data binding and input stay in BG3's native context-menu scope.
use super::{Tree, literal};

pub(crate) fn menu(controller: bool) -> String {
    let mut t = Tree(r##"
<Grid xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
    xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
    xmlns:ls="clr-namespace:ls;assembly=Code"
    xmlns:b="http://schemas.microsoft.com/xaml/behaviors"
    x:Name="VEPreferences" HorizontalAlignment="Center" VerticalAlignment="Center"
    Width="1" Height="1" IsHitTestVisible="False">
    <b:Interaction.Triggers>
        <b:EventTrigger EventName="Loaded">
            <b:ChangePropertyAction TargetName="VELoaded" PropertyName="Text" Value="Ready"/>
        </b:EventTrigger>
        <b:EventTrigger EventName="Unloaded">
            <b:ChangePropertyAction TargetName="VELoaded" PropertyName="Text" Value=""/>
        </b:EventTrigger>
    </b:Interaction.Triggers>
    <TextBlock x:Name="VELoaded" Visibility="Collapsed"/>
    <TextBlock x:Name="VEIsOpen" Visibility="Collapsed" Text="{Binding IsOpen, ElementName=VESheet}"/>
    <TextBlock x:Name="VEIdentity" Visibility="Collapsed"/>
    <TextBlock x:Name="VEPlayerActor" Visibility="Collapsed" Text="{Binding DataContext.CurrentPlayer.SelectedCharacter.EntityUUID, RelativeSource={RelativeSource AncestorType={x:Type ls:UIWidget}}}"/>
    <TextBlock x:Name="VEPageActor" Visibility="Collapsed" Text="{Binding SelectedCharacter.EntityUUID}"/>
    <TextBlock x:Name="VEUser" Visibility="Collapsed" Text="{Binding DataContext.CurrentPlayer.UserId, RelativeSource={RelativeSource AncestorType={x:Type ls:UIWidget}}}"/>
    <ToggleButton x:Name="VEActive" Visibility="Collapsed" Focusable="False">
        <b:Interaction.Triggers>
            <b:EventTrigger EventName="Checked">
                <b:InvokeCommandAction Command="{Binding ShowContextMenuCommand, RelativeSource={RelativeSource AncestorType={x:Type ls:UIWidget}}}" CommandParameter="{Binding ElementName=VEAnchor}"/>
                <ls:SetMoveFocusAction TargetObject="{Binding RelativeSource={RelativeSource AncestorType={x:Type ls:UIWidget}}}"
                    FocusElement="{Binding ElementName=VEAction0}" DeferFocusAction="True"/>
            </b:EventTrigger>
            <b:EventTrigger EventName="Unchecked">
                <b:Interaction.Behaviors>
                    <b:ConditionBehavior>
                        <b:ConditionalExpression>
                            <b:ComparisonCondition LeftOperand="{Binding IsOpen, ElementName=VESheet}" Operator="Equal" RightOperand="True"/>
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
    <Grid x:Name="VEAnchor">
        <Grid.ContextMenu>
            <ls:ContextMenu x:Name="VESheet" Placement="Center">
                <b:Interaction.Triggers>
                    <b:EventTrigger EventName="Closed">
                        <b:ChangePropertyAction TargetName="VEActive" PropertyName="IsChecked" Value="False"/>
                    </b:EventTrigger>
                </b:Interaction.Triggers>
                <ls:ContextMenuItem>
                    <ls:ContextMenuItem.Template>
                        <ControlTemplate TargetType="{x:Type ls:ContextMenuItem}">
                            <ContentPresenter Content="{TemplateBinding Header}"/>
                        </ControlTemplate>
                    </ls:ContextMenuItem.Template>
                    <ls:ContextMenuItem.Header>
                        <Border Width="824" Background="#FC161211" Padding="24,18"
                            BorderBrush="#FFB68A53" BorderThickness="2" CornerRadius="6">
                            <StackPanel KeyboardNavigation.TabNavigation="Cycle">
"##.to_owned());
    t.leaf(
        "TextBlock",
        &[
            (
                "Text",
                &literal(&crate::ui::language::labels().text("mod.title")),
            ),
            ("FontSize", "36"),
            ("FontWeight", "DemiBold"),
            ("Foreground", "#FFF2DBAD"),
            ("Margin", "6,0,0,8"),
        ],
    );
    t.0.push_str(r##"<TextBlock x:Name="VEStatus" FontSize="26" Foreground="#FFD6C4A6" TextWrapping="Wrap" Margin="6,0,0,12"/>"##);
    for i in 0..10 {
        t.node(
            "ls:LSToggleButton",
            &[
                ("x:Name", &format!("VEAction{i}")),
                ("HorizontalContentAlignment", "Stretch"),
                ("Margin", "0,0,0,4"),
                ("MinHeight", "47"),
                ("Focusable", "True"),
                ("ls:MoveFocus.Focusable", "True"),
                ("Foreground", "#FFF4E5CE"),
            ],
            |t| {
                if (1..=8).contains(&i) {
                    t.0.push_str(&format!(r#"<ls:LSToggleButton.Style>
                        <Style TargetType="{{x:Type ls:LSToggleButton}}">
                            <Style.Triggers>
                                <DataTrigger Binding="{{Binding Text, ElementName=VERow{i}}}" Value="">
                                    <Setter Property="Visibility" Value="Collapsed"/>
                                </DataTrigger>
                            </Style.Triggers>
                        </Style>
                    </ls:LSToggleButton.Style>"#));
                }
                t.node("ls:LSToggleButton.Template", &[], |tree| {
                    tree.pad_template(controller)
                });
                t.node("StackPanel", &[], |t| {
                    t.leaf(
                        "TextBlock",
                        &[
                            ("x:Name", &format!("VERow{i}")),
                            ("TextWrapping", "Wrap"),
                            ("FontSize", "25"),
                        ],
                    );
                });
            },
        );
    }
    t.0.push_str(
        r#"
                            </StackPanel>
                        </Border>
                    </ls:ContextMenuItem.Header>
                </ls:ContextMenuItem>
            </ls:ContextMenu>
        </Grid.ContextMenu>
    </Grid>
</Grid>"#,
    );
    t.0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_context_scope_with_unique_controls() {
        let tree = menu(false);
        assert!(tree.len() < 65536);
        assert!(tree.contains("EventName=\"Loaded\""));
        assert!(tree.contains("Text=\"{Binding IsOpen, ElementName=VESheet}\""));
        assert!(tree.contains("EventName=\"Closed\""));
        assert_eq!(tree.matches("<ls:ContextMenu ").count(), 1);
        for i in 0..10 {
            assert_eq!(tree.matches(&format!("x:Name=\"VEAction{i}\"")).count(), 1);
            assert_eq!(tree.matches(&format!("x:Name=\"VERow{i}\"")).count(), 1);
        }
    }
    #[test]
    fn controller_highlight_follows_the_menu_cursor() {
        let tree = menu(true);
        assert_eq!(
            tree.matches("Property=\"IsChecked\" Value=\"True\"")
                .count(),
            10
        );
        assert!(!tree.contains("ls:MoveFocus.IsFocused"));
        assert!(menu(false).contains("ls:MoveFocus.IsFocused"));
    }
}
