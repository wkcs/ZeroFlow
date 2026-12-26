import { Section, type SectionProps } from "../ui/Section";

/** 直接复用公共组件库 Section，保持 Studio 内部引用兼容 */
export function StudioSection(props: SectionProps) {
  return <Section {...props} />;
}
