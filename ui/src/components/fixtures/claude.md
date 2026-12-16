## Heading level 2

### Heading level 3

This is **bold**, this is *italic*, this is ~~strikethrough~~, and this is `inline code`.

- First item
  - Nested item
    - Deeply nested item
  - Another nested item
- Second item

1. Step one
2. Step two
3. Step three

- [x] Completed task
- [ ] Pending task
- [ ] Another pending task

| Name | Type | Description |
| --- | :---: | ---: |
| id | number | Unique identifier |
| title | string | Display title |
| done | boolean | Completion state |

> This is a blockquote.
>
> It spans two paragraphs.

```ts
interface Task {
  id: number;
  title: string;
  done: boolean;
}

const toggle = (task: Task): Task => ({ ...task, done: !task.done });
```

---

[Example link](https://example.com)

https://example.com

![Placeholder image](https://placehold.co/300x150)