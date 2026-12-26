import {
  ActivityLogIcon,
  BarChartIcon,
  ChatBubbleIcon,
  CheckboxIcon,
  CodeIcon,
  FileIcon,
  InputIcon,
  LayersIcon,
  PersonIcon,
  RocketIcon,
} from "@radix-ui/react-icons";

export function SurfaceIcon({
  id,
  size = 14,
}: {
  id: string;
  size?: number;
}) {
  const props = { "aria-hidden": true, width: size, height: size } as const;
  switch (id) {
    case "files":
      return <FileIcon {...props} />;
    case "changes":
      return <CodeIcon {...props} />;
    case "checks":
      return <CheckboxIcon {...props} />;
    case "terminal":
      return <InputIcon {...props} />;
    case "worktrees":
      return <LayersIcon {...props} />;
    case "usage":
      return <BarChartIcon {...props} />;
    case "activity":
      return <ActivityLogIcon {...props} />;
    case "agents":
      return <PersonIcon {...props} />;
    case "worker":
      return <RocketIcon {...props} />;
    default:
      return <ChatBubbleIcon {...props} />;
  }
}
