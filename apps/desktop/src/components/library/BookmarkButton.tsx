import { Bookmark } from "lucide-react";
import { IconButton } from "../primitives";

export function BookmarkButton({ marked, saveLabel = "Add bookmark", disabled, onClick }: {
  marked: boolean;
  saveLabel?: string;
  disabled?: boolean;
  onClick: () => void;
}) {
  const action = marked ? "Remove bookmark" : saveLabel;
  return (
    <IconButton className="reader-bookmark" data-marked={marked} disabled={disabled}
      aria-label={action} title={action} onClick={onClick}>
      <Bookmark fill={marked ? "currentColor" : "none"}/>
    </IconButton>
  );
}
